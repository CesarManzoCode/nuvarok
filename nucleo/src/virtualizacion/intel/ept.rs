//! Tabla de páginas extendida (EPT) de una máquina virtual.
//!
//! Traduce direcciones físicas del invitado a direcciones físicas reales con
//! 4 niveles (o 5, si el procesador los tiene y sus direcciones físicas pasan
//! de 48 bits; SDM vol. 3, 31.3). Las entradas intermedias dan todos los
//! permisos y el control va en la hoja.
//!
//! Hojas: de 2 MiB cuando las 512 páginas son contiguas y alineadas, y de
//! 1 GiB cuando las 512 hojas de 2 MiB de una tabla son contiguas e iguales;
//! lo demás, de 4 KiB. Al pasar a 1 GiB la tabla de hojas de 2 MiB se guarda
//! intacta, y quitar cualquier parte la vuelve a poner sin reservar memoria.
//! Las hojas grandes ejecutables se usan solo si el procesador declara que
//! cambiar el tamaño de una página de código no produce #MC.
//!
//! Las páginas de la tabla se cargan al grupo del proceso que creó la máquina
//! y viven hasta que la máquina se destruye.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::{Cache, Error, mapeo};

use super::super::tabla::reservar_tabla;
use super::activacion::{self, Soporte};
use crate::memoria::fisica;
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};
use crate::tareas::Grupo;

/// Bits de una entrada.
mod bits {
    pub const LECTURA: u64 = 1 << 0;
    pub const ESCRITURA: u64 = 1 << 1;
    pub const EJECUCION: u64 = 1 << 2;
    pub const DESPLAZAMIENTO_TIPO: u32 = 3;
    /// Hoja de 2 MiB o 1 GiB.
    pub const GRANDE: u64 = 1 << 7;
    pub const ACCEDIDA: u64 = 1 << 8;
    pub const SUCIA: u64 = 1 << 9;
    pub const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
}
use bits::*;

/// Permisos de una entrada; con todos en cero no está presente.
const PERMISOS: u64 = LECTURA | ESCRITURA | EJECUCION;
const INTERMEDIA: u64 = PERMISOS;
/// Tipos de memoria de EPT.
const TIPO_UC: u64 = 0;
const TIPO_WC: u64 = 1;
const TIPO_WT: u64 = 4;
const TIPO_WB: u64 = 6;

/// Bits del EPTP.
const EPTP_TIPO_WB: u64 = 6;
const EPTP_DESPLAZAMIENTO_NIVELES: u32 = 3;
const EPTP_ACCEDIDA_SUCIA: u64 = 1 << 6;

const ENTRADAS: usize = 512;
type Tabla = [AtomicU64; ENTRADAS];
const DOS_MIB: u64 = 1 << 21;
const UN_GIB: u64 = 1 << 30;

fn tabla(dir: DirFisica) -> &'static Tabla {
    // SEGURIDAD: `dir` es una página de tabla reservada por esta pieza (RAM
    // del mapa directo, alineada a 4 KiB) que vive mientras la tabla exista;
    // sus entradas son atómicas porque el procesador las lee y las marca
    // mientras el invitado corre.
    unsafe { &*fisica_a_virtual(dir).cast::<Tabla>() }
}

/// Índice de `gpa` en el nivel `nivel` (0 = hojas de 4 KiB).
fn indice(gpa: u64, nivel: u32) -> usize {
    ((gpa >> (12 + 9 * nivel)) & 0x1FF) as usize
}

/// Hoja de 4 KiB para `fisica`; con `GRANDE`, de 2 MiB o 1 GiB.
fn hoja(fisica: DirFisica, permisos: u32, cache: Cache) -> u64 {
    let tipo = match cache {
        Cache::Normal => TIPO_WB,
        Cache::CombinarEscrituras => TIPO_WC,
        Cache::SinCache => TIPO_UC,
        Cache::EscrituraDirecta => TIPO_WT,
    };
    let mut entrada = (fisica.0 & DIRECCION) | LECTURA | (tipo << DESPLAZAMIENTO_TIPO);
    if permisos & mapeo::ESCRIBIR != 0 {
        entrada |= ESCRITURA;
    }
    if permisos & mapeo::EJECUTAR != 0 {
        entrada |= EJECUCION;
    }
    entrada
}

/// Una tabla de hojas de 2 MiB que una hoja de 1 GiB reemplaza.
struct Guardada {
    /// Dirección del invitado, alineada a 1 GiB.
    gpa: u64,
    tabla: DirFisica,
}

/// Tabla extendida. La protege el cerrojo de la memoria de su máquina; el
/// procesador la recorre en paralelo, por eso una entrada se publica completa.
pub struct TablaEpt {
    raiz: DirFisica,
    /// Nivel de la raíz: 3 con 4 niveles, 4 con 5.
    nivel_raiz: u32,
    limite: u64,
    soporte: &'static Soporte,
    grupo: Arc<Grupo>,
    paginas: u64,
    guardadas: Vec<Guardada>,
}

impl TablaEpt {
    /// Tabla vacía (solo la raíz), cargada a `grupo`.
    pub fn nueva(soporte: &'static Soporte, grupo: Arc<Grupo>) -> Result<TablaEpt, Error> {
        let raiz = reservar_tabla(&grupo)?;
        let cinco = soporte.niveles_ept == 5;
        Ok(TablaEpt {
            raiz,
            nivel_raiz: soporte.niveles_ept - 1,
            limite: if cinco { 1 << soporte.bits_fisicos } else { 1 << 48 },
            soporte,
            grupo,
            paginas: 1,
            guardadas: Vec::new(),
        })
    }

    /// Puntero para el VMCS: raíz, niveles, tablas en WB y bits A/D.
    pub fn eptp(&self) -> u64 {
        let marcas = if self.soporte.accedida_sucia { EPTP_ACCEDIDA_SUCIA } else { 0 };
        self.raiz.0 | EPTP_TIPO_WB | (u64::from(self.nivel_raiz) << EPTP_DESPLAZAMIENTO_NIVELES) | marcas
    }

    /// Primera dirección física del invitado que la tabla no cubre.
    pub fn limite(&self) -> u64 {
        self.limite
    }

    /// Instala `paginas` desde `gpa`. Si falla, lo ya puesto queda (quien
    /// llama lo quita).
    pub fn instalar(&mut self, gpa: u64, paginas: &[DirFisica], permisos: u32, cache: Cache) -> Result<(), Error> {
        let fin = (paginas.len() as u64).checked_mul(PAGINA).and_then(|largo| gpa.checked_add(largo));
        if gpa % PAGINA != 0 || fin.is_none_or(|fin| fin > self.limite) {
            return Err(Error::FueraDeRango);
        }
        let grandes = self.soporte.hojas_2m && (permisos & mapeo::EJECUTAR == 0 || activacion::codigo_grande());
        let mut actual = gpa;
        let mut resto = paginas;
        while let Some(&primera) = resto.first() {
            if grandes
                && actual % DOS_MIB == 0
                && primera.0 % DOS_MIB == 0
                && let Some(bloque) = resto.get(..ENTRADAS)
                && bloque.iter().enumerate().all(|(k, p)| p.0 == primera.0 + k as u64 * PAGINA)
                && self.instalar_2m(actual, hoja(primera, permisos, cache) | GRANDE)?
            {
                actual += DOS_MIB;
                resto = &resto[ENTRADAS..];
                continue;
            }
            let hojas = self.bajar(actual, 0)?;
            tabla(hojas)[indice(actual, 0)].store(hoja(primera, permisos, cache), Ordering::Release);
            actual += PAGINA;
            resto = &resto[1..];
        }
        Ok(())
    }

    /// Pone una hoja de 2 MiB. `false` si ahí ya hay una tabla de hojas de 4 KiB.
    fn instalar_2m(&mut self, gpa: u64, entrada: u64) -> Result<bool, Error> {
        let directorio = self.bajar(gpa, 1)?;
        let ranura = &tabla(directorio)[indice(gpa, 1)];
        let previa = ranura.load(Ordering::Acquire);
        if previa & PERMISOS != 0 && previa & GRANDE == 0 {
            return Ok(false);
        }
        ranura.store(entrada, Ordering::Release);
        if self.soporte.hojas_1g {
            self.subir_a_1g(gpa & !(UN_GIB - 1), directorio);
        }
        Ok(true)
    }

    /// Reemplaza por una hoja de 1 GiB el directorio lleno de hojas de 2 MiB
    /// contiguas e iguales. La traducción no cambia, así que no hay que vaciar nada.
    fn subir_a_1g(&mut self, gpa: u64, directorio: DirFisica) {
        let sin_marcas = |v: u64| v & !(ACCEDIDA | SUCIA);
        let entradas = tabla(directorio);
        let primera = sin_marcas(entradas[0].load(Ordering::Acquire));
        if primera & PERMISOS == 0 || primera & GRANDE == 0 || (primera & DIRECCION) % UN_GIB != 0 {
            return;
        }
        let iguales =
            entradas.iter().enumerate().all(|(k, e)| sin_marcas(e.load(Ordering::Acquire)) == primera + k as u64 * DOS_MIB);
        // Sin lugar para anotar la tabla, se queda en hojas de 2 MiB.
        if !iguales || self.guardadas.try_reserve(1).is_err() {
            return;
        }
        let Some(superior) = self.buscar(gpa, 2) else {
            return;
        };
        self.guardadas.push(Guardada { gpa, tabla: directorio });
        superior.store(primera, Ordering::Release);
    }

    /// Vuelve a poner el directorio de hojas de 2 MiB que reemplazó la hoja
    /// de 1 GiB de `gpa`, si la hay.
    fn bajar_de_1g(&mut self, gpa: u64) {
        let base = gpa & !(UN_GIB - 1);
        if let Some(k) = self.guardadas.iter().position(|g| g.gpa == base)
            && let Some(superior) = self.buscar(base, 2)
        {
            let guardada = self.guardadas.swap_remove(k);
            superior.store(guardada.tabla.0 | INTERMEDIA, Ordering::Release);
        }
    }

    /// Ranura de `gpa` en el nivel `nivel`, si las tablas de arriba existen.
    fn buscar(&self, gpa: u64, nivel: u32) -> Option<&'static AtomicU64> {
        let mut actual = self.raiz;
        for n in (nivel + 1..=self.nivel_raiz).rev() {
            let valor = tabla(actual)[indice(gpa, n)].load(Ordering::Acquire);
            if valor & PERMISOS == 0 || valor & GRANDE != 0 {
                return None;
            }
            actual = DirFisica(valor & DIRECCION);
        }
        Some(&tabla(actual)[indice(gpa, nivel)])
    }

    /// Tabla del nivel `nivel` que cubre `gpa`, creando las que falten.
    fn bajar(&mut self, gpa: u64, nivel: u32) -> Result<DirFisica, Error> {
        self.bajar_de_1g(gpa);
        let mut actual = self.raiz;
        for n in (nivel + 1..=self.nivel_raiz).rev() {
            let ranura = &tabla(actual)[indice(gpa, n)];
            let valor = ranura.load(Ordering::Acquire);
            actual = if valor & PERMISOS == 0 {
                let nueva = reservar_tabla(&self.grupo)?;
                self.paginas += 1;
                ranura.store(nueva.0 | INTERMEDIA, Ordering::Release);
                nueva
            } else if valor & GRANDE != 0 {
                // Quien llama solo instala donde no hay nada puesto.
                crate::error!("virtualizacion: ya hay una hoja grande de EPT en {:#x} ({:#x})", gpa, valor);
                return Err(Error::Interno);
            } else {
                DirFisica(valor & DIRECCION)
            };
        }
        Ok(actual)
    }

    /// Entrada de `gpa` en cada nivel, de la raíz a la hoja (0 donde no hay).
    pub fn entradas(&self, gpa: u64) -> [u64; 5] {
        let mut salida = [0; 5];
        for (k, nivel) in (0..=self.nivel_raiz).rev().enumerate() {
            let Some(ranura) = self.buscar(gpa, nivel) else {
                break;
            };
            salida[k] = ranura.load(Ordering::Acquire);
        }
        salida
    }

    /// Indica si la hoja de `gpa` permite el acceso.
    pub fn permite(&self, gpa: u64, escritura: bool, ejecucion: bool) -> bool {
        if gpa >= self.limite {
            return false;
        }
        for nivel in (0..=self.nivel_raiz).rev() {
            let Some(ranura) = self.buscar(gpa, nivel) else {
                return false;
            };
            let valor = ranura.load(Ordering::Acquire);
            if valor & PERMISOS == 0 {
                return false;
            }
            if nivel == 0 || valor & GRANDE != 0 {
                return (!escritura || valor & ESCRITURA != 0) && (!ejecucion || valor & EJECUCION != 0);
            }
        }
        false
    }

    /// Quita las hojas de `[desde, hasta)`. Una hoja de 2 MiB se quita entera:
    /// solo la pone un trozo que la llena, y los trozos se quitan completos.
    pub fn quitar(&mut self, desde: u64, hasta: u64) {
        let hasta = hasta.min(self.limite);
        let mut gpa = desde;
        while gpa < hasta {
            self.bajar_de_1g(gpa);
            let siguiente_2m = (gpa & !(DOS_MIB - 1)) + DOS_MIB;
            let Some(directorio) = self.buscar(gpa, 1) else {
                gpa = siguiente_2m;
                continue;
            };
            let valor = directorio.load(Ordering::Acquire);
            if valor & PERMISOS == 0 {
                gpa = siguiente_2m;
            } else if valor & GRANDE != 0 {
                directorio.store(0, Ordering::Release);
                gpa = siguiente_2m;
            } else {
                let hojas = tabla(DirFisica(valor & DIRECCION));
                let fin = siguiente_2m.min(hasta);
                while gpa < fin {
                    hojas[indice(gpa, 0)].store(0, Ordering::Release);
                    gpa += PAGINA;
                }
            }
        }
    }

    fn liberar_tabla(&mut self, dir: DirFisica) {
        fisica::liberar_pagina(dir);
        self.grupo.descargar_memoria(PAGINA);
        self.paginas -= 1;
    }

    fn liberar_nivel(&mut self, dir: DirFisica, nivel: u32) {
        if nivel > 0 {
            for ranura in tabla(dir).iter() {
                let valor = ranura.load(Ordering::Acquire);
                if valor & PERMISOS != 0 && valor & GRANDE == 0 {
                    self.liberar_nivel(DirFisica(valor & DIRECCION), nivel - 1);
                }
            }
        }
        self.liberar_tabla(dir);
    }
}

impl Drop for TablaEpt {
    /// Libera todas las tablas. Solo se suelta cuando ningún procesador
    /// virtual de la máquina existe, y todo procesador virtual vacía lo
    /// derivado de su EPTP antes de su primera entrada en cada CPU: una
    /// traducción vieja no sirve a una tabla nueva en la misma página.
    fn drop(&mut self) {
        while let Some(g) = self.guardadas.pop() {
            self.liberar_tabla(g.tabla);
        }
        let (raiz, nivel) = (self.raiz, self.nivel_raiz);
        self.liberar_nivel(raiz, nivel);
        assert!(self.paginas == 0, "virtualizacion: la tabla extendida perdió la cuenta de sus páginas");
    }
}
