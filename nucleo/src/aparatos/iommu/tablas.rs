//! Tablas de páginas de E/S y dominios de traducción.
//!
//! Cada dominio tiene su número (DomainID, único en todo el sistema) y una
//! tabla de cuatro niveles (modo 4: direcciones de bus de 48 bits) en páginas
//! de 4 KiB. Las entradas intermedias dan lectura y escritura; los permisos
//! reales están en la hoja. Las hojas llevan FC (coherencia forzada).
//!
//! Cambiar el mapeo no basta: hay que invalidar lo que las unidades guardaron
//! del dominio (`invalidar`). Mientras el mapeo y la invalidación no terminan,
//! el que llama no suelta las páginas.

use alloc::sync::Arc;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::Error;

use super::{pagina_en_cero, sincronizar, unidad, unidades};
use crate::memoria::{DirFisica, PAGINA, fisica, fisica_a_virtual};
use crate::sinc::Candado;

const PRESENTE: u64 = 1 << 0;
const NIVEL_DESPLAZAMIENTO: u64 = 9;
const COHERENCIA_FORZADA: u64 = 1 << 60;
pub const LEER: u64 = 1 << 61;
pub const ESCRIBIR: u64 = 1 << 62;
const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
/// Bits de dirección de bus que cubre el modo 4.
pub const BITS_BUS: u32 = 48;

/// Números de dominio en uso (bit por número). El 0 es el de los aparatos
/// bloqueados y no se entrega.
static NUMEROS: Candado<[u64; 1024]> = Candado::new([0; 1024]);

fn reservar_numero() -> Result<u16, Error> {
    let mut n = NUMEROS.lock();
    n[0] |= 1;
    for (i, palabra) in n.iter_mut().enumerate() {
        if *palabra != u64::MAX {
            let bit = (!*palabra).trailing_zeros();
            *palabra |= 1 << bit;
            return Ok((i * 64) as u16 + bit as u16);
        }
    }
    Err(Error::SinRecursos)
}

fn liberar_numero(numero: u16) {
    if numero != 0 {
        NUMEROS.lock()[usize::from(numero) / 64] &= !(1 << (numero % 64));
    }
}

/// Un dominio de traducción.
pub struct Dominio {
    pub numero: u16,
    raiz: DirFisica,
    /// Serializa los cambios de la tabla.
    cambio: Candado<()>,
    /// Unidades que lo pueden tener guardado (bit por índice de unidad).
    unidades: AtomicU64,
}

fn entrada(tabla: DirFisica, indice: u64) -> *mut u64 {
    // El índice es de 9 bits: la entrada queda dentro de la página.
    (fisica_a_virtual(tabla) as u64 + 8 * (indice & 0x1FF)) as *mut u64
}

fn leer_entrada(tabla: DirFisica, indice: u64) -> u64 {
    // SEGURIDAD: `tabla` es una página de tabla del dominio, en el mapa
    // directo; la entrada está alineada a 8 dentro de ella.
    unsafe { read_volatile(entrada(tabla, indice)) }
}

fn escribir_entrada(tabla: DirFisica, indice: u64, valor: u64) {
    let p = entrada(tabla, indice);
    // SEGURIDAD: como en `leer_entrada`; una escritura de 64 bits es atómica
    // para la unidad, que nunca ve una entrada a medias.
    unsafe { write_volatile(p, valor) };
    sincronizar(p as u64, 8);
}

fn indice_en(nivel: u32, direccion: u64) -> u64 {
    (direccion >> (12 + 9 * (nivel - 1))) & 0x1FF
}

impl Dominio {
    pub fn nuevo() -> Result<Arc<Dominio>, Error> {
        let numero = reservar_numero()?;
        let raiz = match pagina_en_cero(0) {
            Ok(r) => r,
            Err(e) => {
                liberar_numero(numero);
                return Err(e);
            }
        };
        sincronizar(fisica_a_virtual(raiz) as u64, PAGINA);
        Ok(Arc::new(Dominio { numero, raiz, cambio: Candado::new(()), unidades: AtomicU64::new(0) }))
    }

    /// Raíz de la tabla (para la DTE).
    pub fn raiz(&self) -> DirFisica {
        self.raiz
    }

    /// Anota que la unidad `indice` puede tener guardado el dominio.
    pub fn usado_por(&self, indice: usize) {
        if indice < 64 {
            self.unidades.fetch_or(1 << indice, Ordering::AcqRel);
        }
    }

    /// Mapea `paginas.len()` páginas desde `bus` (alineada a página) a las
    /// direcciones físicas dadas, con `permisos` (`LEER | ESCRIBIR`). Si algo
    /// falla, deshace lo que alcanzó a mapear. Después invalida.
    pub fn mapear(&self, bus: u64, paginas: &[DirFisica], permisos: u64) -> Result<(), Error> {
        let largo = (paginas.len() as u64).checked_mul(PAGINA).ok_or(Error::FueraDeRango)?;
        let fin = bus.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if bus % PAGINA != 0 || fin > (1 << BITS_BUS) {
            return Err(Error::FueraDeRango);
        }
        let resultado = {
            let _cambio = self.cambio.lock();
            let mut hechas = 0;
            let mut r = Ok(());
            for (i, &p) in paginas.iter().enumerate() {
                let direccion = bus + i as u64 * PAGINA;
                match self.hoja(direccion, true) {
                    Ok(Some((tabla, indice))) => {
                        if leer_entrada(tabla, indice) & PRESENTE != 0 {
                            crate::error!(
                                "iommu: el dominio {} ya tenía mapeada la dirección de bus {:#x}",
                                self.numero,
                                direccion
                            );
                            r = Err(Error::YaExiste);
                            break;
                        }
                        escribir_entrada(
                            tabla,
                            indice,
                            (p.0 & DIRECCION) | (permisos & (LEER | ESCRIBIR)) | COHERENCIA_FORZADA | PRESENTE,
                        );
                        hechas += 1;
                    }
                    Ok(None) => unreachable!("iommu: `hoja` con crear devolvió None"),
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
            }
            if r.is_err() {
                for i in 0..hechas {
                    self.quitar_hoja(bus + i as u64 * PAGINA);
                }
            }
            r
        };
        // Se invalida también al mapear: una unidad que guarda entradas no
        // presentes (NpCache) no vería las nuevas.
        let invalidado = self.invalidar(bus, largo);
        resultado.and(invalidado)
    }

    /// Quita el mapeo de `[bus, bus + largo)` e invalida. Si la invalidación
    /// falla, devuelve el error: las páginas pueden seguir alcanzables y el
    /// que llama no debe soltarlas.
    pub fn desmapear(&self, bus: u64, largo: u64) -> Result<(), Error> {
        {
            let _cambio = self.cambio.lock();
            let mut d = bus;
            while d < bus.saturating_add(largo) {
                self.quitar_hoja(d);
                d += PAGINA;
            }
        }
        self.invalidar(bus, largo)
    }

    fn quitar_hoja(&self, direccion: u64) {
        if let Ok(Some((tabla, indice))) = self.hoja(direccion, false) {
            escribir_entrada(tabla, indice, 0);
        }
    }

    /// Tabla de nivel 1 e índice de la hoja de `direccion`. Con `crear`, arma
    /// las tablas intermedias que falten. Se llama con `cambio` tomado.
    fn hoja(&self, direccion: u64, crear: bool) -> Result<Option<(DirFisica, u64)>, Error> {
        let mut tabla = self.raiz;
        for nivel in (2..=4u32).rev() {
            let i = indice_en(nivel, direccion);
            let e = leer_entrada(tabla, i);
            tabla = if e & PRESENTE != 0 {
                DirFisica(e & DIRECCION)
            } else if crear {
                let nueva = pagina_en_cero(0)?;
                sincronizar(fisica_a_virtual(nueva) as u64, PAGINA);
                escribir_entrada(
                    tabla,
                    i,
                    nueva.0 | (u64::from(nivel - 1) << NIVEL_DESPLAZAMIENTO) | LEER | ESCRIBIR | PRESENTE,
                );
                nueva
            } else {
                return Ok(None);
            };
        }
        Ok(Some((tabla, indice_en(1, direccion))))
    }

    /// Invalida `[bus, bus + largo)` en cada unidad que puede tener guardado
    /// el dominio y espera a que terminen.
    pub fn invalidar(&self, bus: u64, largo: u64) -> Result<(), Error> {
        let mascara = self.unidades.load(Ordering::Acquire);
        let comando = unidad::invalidar_paginas(self.numero, bus, largo);
        let mut resultado = Ok(());
        for u in unidades() {
            if u.indice < 64 && mascara & (1 << u.indice) != 0 {
                if let Err(e) = u.ejecutar(&[comando]) {
                    resultado = Err(e);
                }
            }
        }
        resultado
    }

    /// Libera las tablas de un nivel y lo que cuelga de ellas.
    fn liberar_tabla(tabla: DirFisica, nivel: u32) {
        if nivel > 1 {
            for i in 0..512 {
                let e = leer_entrada(tabla, i);
                if e & PRESENTE != 0 {
                    Dominio::liberar_tabla(DirFisica(e & DIRECCION), nivel - 1);
                }
            }
        }
        fisica::liberar_pagina(tabla);
    }
}

impl Drop for Dominio {
    /// Solo se suelta cuando ninguna DTE lo nombra y ninguna fijación lo usa:
    /// sus entradas ya se invalidaron al quitarlo de cada aparato.
    fn drop(&mut self) {
        // Antes de reutilizar el número y las páginas, ninguna unidad debe
        // guardar nada de este dominio. Si una no confirma, las tablas se
        // pierden a propósito: es mejor perder memoria que dejar que una
        // traducción vieja apunte a páginas reutilizadas.
        if let Err(e) = self.invalidar(0, u64::MAX) {
            crate::error!(
                "iommu: no se confirmó la invalidación del dominio {} al soltarlo ({:?}); sus tablas y su número quedan sin reutilizar",
                self.numero,
                e
            );
            return;
        }
        Dominio::liberar_tabla(self.raiz, 4);
        liberar_numero(self.numero);
    }
}
