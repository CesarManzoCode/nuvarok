//! Tablas de páginas de E/S y dominios de VT-d.
//!
//! Un dominio es de una sola unidad: sus niveles, sus tamaños de página y su
//! coherencia son los de ella, y su número sale de los suyos. Las tablas son de
//! segundo nivel (3, 4 o 5 niveles) o de primer nivel (4 niveles, con el
//! formato de x86-64), según el modo de la unidad. Las hojas son de 4 KiB, 2 MiB
//! o 1 GiB: se usa la mayor que admite la unidad y permite la alineación.
//!
//! Cambiar el mapeo no basta: hay que invalidar lo que la unidad guardó
//! (`invalidar`). Mientras eso no termina, el que llama no suelta las páginas.

use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::Error;

use super::super::{ESCRIBIR, LEER, RangoFirmware, pagina_en_cero, vaciar_cache};
use super::cola::Orden;
use super::registros::{cap, ecap};
use super::unidad::{Modo, Unidad};
use crate::memoria::{DirFisica, PAGINA, alinear_arriba, fisica, fisica_a_virtual};
use crate::sinc::Candado;

const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
/// Hoja de 2 MiB o 1 GiB (los dos formatos).
const GRANDE: u64 = 1 << 7;

// Segundo nivel.
const S_LEER: u64 = 1 << 0;
const S_ESCRIBIR: u64 = 1 << 1;
/// Fuerza la coherencia de los accesos (solo en hojas y si la unidad lo admite).
const S_COHERENTE: u64 = 1 << 11;

// Primer nivel. Los bits de usado y escrito van puestos: la unidad no tiene
// que escribirlos, y sin coherencia no podría.
const P_PRESENTE: u64 = 1 << 0;
const P_ESCRIBIR: u64 = 1 << 1;
const P_USUARIO: u64 = 1 << 2;
const P_USADO: u64 = 1 << 5;
const P_ESCRITO: u64 = 1 << 6;

/// Un aparato con ATS encendido que usa el dominio.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConAts {
    pub id: u16,
    pub pendientes: u8,
}

pub struct Dominio {
    pub numero: u16,
    pub bits_bus: u32,
    pub(super) unidad: &'static Unidad,
    pub(super) raiz: DirFisica,
    /// Serializa los cambios de la tabla.
    cambio: Candado<()>,
    /// Aparatos cuyo TLB hay que invalidar también.
    pub(super) con_ats: Candado<Vec<ConAts>>,
}

/// Bytes que cubre una entrada de un nivel (1: 4 KiB, 2: 2 MiB, 3: 1 GiB).
fn alcance(nivel: u32) -> u64 {
    PAGINA << (9 * (nivel - 1))
}

fn puntero(tabla: DirFisica, direccion: u64, nivel: u32) -> *mut u64 {
    // El índice es de 9 bits: la entrada queda dentro de la página.
    (fisica_a_virtual(tabla) as u64 + 8 * ((direccion / alcance(nivel)) & 0x1FF)) as *mut u64
}

fn leer_entrada(p: *mut u64) -> u64 {
    // SEGURIDAD: `p` sale de `puntero`: una entrada alineada a 8 dentro de una
    // página de tabla del dominio, en el mapa directo.
    unsafe { read_volatile(p) }
}

impl Dominio {
    pub(super) fn nuevo(unidad: &'static Unidad) -> Result<Dominio, Error> {
        if unidad.modo.is_none() {
            return Err(Error::NoSoportado);
        }
        let raiz = pagina_en_cero(0)?;
        let Some(numero) = tomar_numero(unidad) else {
            fisica::liberar_pagina(raiz);
            crate::error!("iommu: la unidad {} no tiene más números de dominio", unidad.indice + 1);
            return Err(Error::SinRecursos);
        };
        let d = Dominio {
            numero,
            bits_bus: unidad.bits_bus,
            unidad,
            raiz,
            cambio: Candado::new(()),
            con_ats: Candado::new(Vec::new()),
        };
        d.sincronizar(fisica_a_virtual(raiz) as u64, PAGINA);
        Ok(d)
    }

    pub(super) fn primer_nivel(&self) -> bool {
        self.unidad.modo == Some(Modo::EscalablePrimero)
    }

    /// La unidad recorre estas tablas con coherencia de caché.
    fn coherente(&self) -> bool {
        self.unidad.tiene(if self.unidad.escalable() { ecap::TABLAS_COHERENTES } else { ecap::COHERENTE })
    }

    fn sincronizar(&self, virtual_: u64, largo: u64) {
        if !self.coherente() {
            vaciar_cache(virtual_, largo);
        }
    }

    fn escribir_entrada(&self, p: *mut u64, valor: u64) {
        // SEGURIDAD: como en `leer_entrada`; 64 bits de una vez, así la unidad
        // nunca ve una entrada a medias.
        unsafe { write_volatile(p, valor) };
        self.sincronizar(p as u64, 8);
    }

    fn admite_hoja(&self, nivel: u32) -> bool {
        match (self.primer_nivel(), nivel) {
            (_, 1) | (true, 2) => true,
            (true, 3) => self.unidad.cap & cap::PRIMER_NIVEL_1G != 0,
            (false, 2) => self.unidad.cap & (1 << 34) != 0,
            (false, 3) => self.unidad.cap & (1 << 35) != 0,
            _ => false,
        }
    }

    fn valor_tabla(&self, tabla: DirFisica) -> u64 {
        tabla.0 | if self.primer_nivel() { P_PRESENTE | P_ESCRIBIR | P_USUARIO | P_USADO } else { S_LEER | S_ESCRIBIR }
    }

    /// Hoja con `permisos`. El primer nivel no puede negar la lectura, y una
    /// unidad que no perdona la lectura vacía (ZLR) la necesita para que el
    /// aparato confirme sus escrituras: ahí «solo escribir» también deja leer.
    fn valor_hoja(&self, fisica: u64, permisos: u64, nivel: u32) -> u64 {
        let escribir = permisos & ESCRIBIR != 0;
        let mut v = fisica & DIRECCION;
        if nivel > 1 {
            v |= GRANDE;
        }
        if self.primer_nivel() {
            v |= P_PRESENTE | P_USUARIO | P_USADO | P_ESCRITO;
            if escribir {
                v |= P_ESCRIBIR;
            }
            return v;
        }
        if permisos & LEER != 0 || self.unidad.cap & cap::LECTURA_VACIA == 0 {
            v |= S_LEER;
        }
        if escribir {
            v |= S_ESCRIBIR;
        }
        if self.unidad.tiene(ecap::FORZAR_COHERENCIA) {
            v |= S_COHERENTE;
        }
        v
    }

    /// Mapea `paginas` desde `bus` (alineada a página) con `permisos`. Si algo
    /// falla, deshace lo que alcanzó a mapear.
    pub fn mapear(&self, bus: u64, paginas: &[DirFisica], permisos: u64) -> Result<(), Error> {
        let largo = (paginas.len() as u64).checked_mul(PAGINA).ok_or(Error::FueraDeRango)?;
        self.comprobar(bus, largo, permisos)?;
        self.mapear_con(bus, largo, |hecho| {
            // Tramo de páginas físicas seguidas que empieza en `hecho`.
            let resto = &paginas[(hecho / PAGINA) as usize..];
            let seguidas = 1 + resto.windows(2).take_while(|p| p[0].0.checked_add(PAGINA) == Some(p[1].0)).count();
            (resto[0].0, seguidas as u64 * PAGINA)
        }, permisos)
    }

    /// Mapea un rango del firmware uno a uno.
    pub fn mapear_identidad(&self, r: &RangoFirmware) -> Result<(), Error> {
        let inicio = r.inicio & !(PAGINA - 1);
        let fin = r.inicio.checked_add(r.largo).and_then(|f| alinear_arriba(f, PAGINA)).ok_or(Error::FueraDeRango)?;
        self.comprobar(inicio, fin - inicio, r.permisos)?;
        self.mapear_con(inicio, fin - inicio, |hecho| (inicio + hecho, fin - inicio - hecho), r.permisos)
    }

    fn comprobar(&self, bus: u64, largo: u64, permisos: u64) -> Result<(), Error> {
        let fin = bus.checked_add(largo).ok_or(Error::FueraDeRango)?;
        if bus % PAGINA != 0 || fin > 1 << self.bits_bus {
            return Err(Error::FueraDeRango);
        }
        if permisos & (LEER | ESCRIBIR) == 0 {
            return Err(Error::ArgumentoInvalido);
        }
        Ok(())
    }

    /// Mapea `largo` bytes desde `bus`; `tramo(hecho)` da la dirección física
    /// que sigue y cuántos bytes seguidos hay desde ella.
    fn mapear_con(&self, bus: u64, largo: u64, tramo: impl Fn(u64) -> (u64, u64), permisos: u64) -> Result<(), Error> {
        let resultado = {
            let _cambio = self.cambio.lock();
            let mut hecho = 0;
            let mut r = Ok(());
            'todo: while hecho < largo {
                let (mut fisica, mut resto) = tramo(hecho);
                while resto > 0 {
                    match self.poner_hoja(bus + hecho, fisica, resto, permisos) {
                        Ok(n) => {
                            fisica += n;
                            resto -= n;
                            hecho += n;
                        }
                        Err(e) => {
                            r = Err(e);
                            break 'todo;
                        }
                    }
                }
            }
            if r.is_err() {
                // Lo puesto son hojas enteras: quitarlas no puede fallar.
                let _ = self.quitar(bus, hecho);
            }
            r
        };
        // Una unidad con modo de caché guarda también lo no presente; las
        // demás solo pueden tener que vaciar sus búferes. Al deshacer, lo
        // puesto pudo llegar a usarse.
        let visto = if self.unidad.cap & cap::MODO_CACHE != 0 || resultado.is_err() {
            self.invalidar(bus, largo)
        } else {
            self.unidad.publicar_cambios()
        };
        match visto {
            Ok(()) => resultado,
            Err(e) => Err(e),
        }
    }

    /// Pone una hoja, la mayor que se pueda, y devuelve los bytes que cubre.
    /// Se llama con `cambio` tomado.
    fn poner_hoja(&self, bus: u64, fisica: u64, resto: u64, permisos: u64) -> Result<u64, Error> {
        let cabe = |nivel: u32| {
            let a = alcance(nivel);
            self.admite_hoja(nivel) && resto >= a && bus % a == 0 && fisica % a == 0
        };
        let deseado = if cabe(3) {
            3
        } else if cabe(2) {
            2
        } else {
            1
        };
        let mut tabla = self.raiz;
        let mut nivel = self.unidad.niveles;
        loop {
            let p = puntero(tabla, bus, nivel);
            let e = leer_entrada(p);
            // Donde ya hay una tabla se baja, aunque cupiera una hoja grande:
            // nunca se cambia una tabla por una hoja.
            if nivel <= deseado && e == 0 {
                self.escribir_entrada(p, self.valor_hoja(fisica, permisos, nivel));
                return Ok(alcance(nivel));
            }
            if e != 0 && (nivel == 1 || e & GRANDE != 0) {
                crate::error!("iommu: el dominio {} ya tenía mapeada la dirección de bus {:#x}", self.numero, bus);
                return Err(Error::YaExiste);
            }
            tabla = if e != 0 {
                DirFisica(e & DIRECCION)
            } else {
                let nueva = pagina_en_cero(0)?;
                self.sincronizar(fisica_a_virtual(nueva) as u64, PAGINA);
                self.escribir_entrada(p, self.valor_tabla(nueva));
                nueva
            };
            nivel -= 1;
        }
    }

    /// Quita el mapeo de `[bus, bus + largo)` e invalida. Con error, las
    /// páginas pueden seguir alcanzables y el que llama no debe soltarlas.
    pub fn desmapear(&self, bus: u64, largo: u64) -> Result<(), Error> {
        let quitado = {
            let _cambio = self.cambio.lock();
            self.quitar(bus, largo)
        };
        self.invalidar(bus, largo).and(quitado)
    }

    /// Quita las hojas del rango. Una hoja grande que se sale del rango no se
    /// parte: se deja y se devuelve error (se desmapea lo mismo que se mapeó).
    fn quitar(&self, bus: u64, largo: u64) -> Result<(), Error> {
        let fin = bus.saturating_add(largo).min(1 << self.bits_bus);
        let mut resultado = Ok(());
        let mut d = bus;
        while d < fin {
            let mut tabla = self.raiz;
            let mut nivel = self.unidad.niveles;
            loop {
                let p = puntero(tabla, d, nivel);
                let e = leer_entrada(p);
                if e != 0 && nivel > 1 && e & GRANDE == 0 {
                    tabla = DirFisica(e & DIRECCION);
                    nivel -= 1;
                    continue;
                }
                let a = alcance(nivel);
                if e != 0 {
                    if d % a == 0 && fin - d >= a {
                        self.escribir_entrada(p, 0);
                    } else {
                        crate::error!(
                            "iommu: desmapear {:#x}..{:#x} del dominio {} corta una página de {} KiB en {:#x}; se deja mapeada",
                            bus,
                            fin,
                            self.numero,
                            a / 1024,
                            d & !(a - 1)
                        );
                        resultado = Err(Error::ArgumentoInvalido);
                    }
                }
                d = (d & !(a - 1)) + a;
                break;
            }
        }
        resultado
    }

    /// Olvida en la unidad, y en los aparatos con ATS, lo guardado de
    /// `[bus, bus + largo)`, y espera a que termine.
    pub fn invalidar(&self, bus: u64, largo: u64) -> Result<(), Error> {
        if largo == 0 {
            return Ok(());
        }
        let ultima = bus.saturating_add(largo - 1) / PAGINA;
        // El bloque alineado más chico que contiene la primera y la última página.
        let orden = u64::BITS - (bus / PAGINA ^ ultima).leading_zeros();
        let maximo = ((self.unidad.cap >> 48) & 0x3F).min(40) as u32;
        let por_paginas = self.unidad.cap & cap::POR_PAGINAS != 0 && orden <= maximo;
        let direccion = if por_paginas { bus & !((PAGINA << orden) - 1) } else { 0 };
        let (dominio, orden) = (self.numero, orden as u8);
        self.con_orden(match (por_paginas, self.primer_nivel()) {
            // Por dominio vale para las tablas de los dos niveles.
            (false, _) => Orden::IotlbDominio { dominio },
            (true, false) => Orden::IotlbPaginas { dominio, direccion, orden },
            (true, true) => Orden::PrimerNivelPaginas { dominio, direccion, orden },
        })
    }

    /// Olvida todo lo guardado del dominio.
    pub(super) fn invalidar_todo(&self) -> Result<(), Error> {
        self.con_orden(Orden::IotlbDominio { dominio: self.numero })
    }

    /// Primero la unidad y después cada aparato, que podría volver a pedirle
    /// lo que acaba de olvidar.
    fn con_orden(&self, iotlb: Orden) -> Result<(), Error> {
        let mut resultado = self.unidad.invalidar(&[iotlb]);
        for a in self.con_ats.lock().iter() {
            resultado = resultado.and(self.unidad.invalidar(&[Orden::TlbAparato { id: a.id, pendientes: a.pendientes }]));
        }
        resultado
    }

    fn liberar_tabla(tabla: DirFisica, nivel: u32) {
        if nivel > 1 {
            for i in 0..512 {
                let e = leer_entrada(puntero(tabla, i * alcance(nivel), nivel));
                if e != 0 && e & GRANDE == 0 {
                    Dominio::liberar_tabla(DirFisica(e & DIRECCION), nivel - 1);
                }
            }
        }
        fisica::liberar_pagina(tabla);
    }
}

impl Drop for Dominio {
    /// Solo se suelta cuando ningún contexto lo nombra y ninguna fijación lo
    /// usa. Si la unidad no confirma que lo olvidó, las tablas y el número se
    /// pierden a propósito: una traducción vieja no debe apuntar a páginas
    /// reutilizadas.
    fn drop(&mut self) {
        if let Err(e) = self.invalidar_todo() {
            crate::error!(
                "iommu: no se confirmó la invalidación del dominio {} al soltarlo ({:?}); sus tablas y su número quedan sin reutilizar",
                self.numero,
                e
            );
            return;
        }
        Dominio::liberar_tabla(self.raiz, self.unidad.niveles);
        let n = usize::from(self.numero);
        self.unidad.numeros.lock()[n / 64] &= !(1 << (n % 64));
    }
}

fn tomar_numero(u: &Unidad) -> Option<u16> {
    let mut mapa = u.numeros.lock();
    let (i, palabra) = mapa.iter_mut().enumerate().find(|(_, p)| **p != u64::MAX)?;
    let bit = (!*palabra).trailing_zeros();
    *palabra |= 1 << bit;
    u16::try_from(i * 64 + bit as usize).ok()
}
