//! Tabla de páginas anidada (NPT) de una máquina virtual.
//!
//! Traduce direcciones físicas del invitado a direcciones físicas reales con
//! el mismo formato que las tablas de modo largo de 4 niveles (manual AMD64,
//! vol. 2, 15.25): toda entrada lleva el bit de usuario (los recorridos
//! anidados cuentan como accesos de usuario), las intermedias dan todos los
//! permisos y el control va en la hoja. Solo hojas de 4 KiB. Las páginas de
//! la tabla se cargan al grupo del proceso que creó la máquina y las tablas
//! intermedias viven hasta que la máquina se destruye.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use comun::arranque::pat;
use comun::llamadas::{Cache, Error, mapeo};

use crate::memoria::fisica::{self, EstadoMarco};
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};
use crate::tareas::Grupo;

/// Bits de una entrada.
mod bits {
    pub const PRESENTE: u64 = 1 << 0;
    pub const ESCRIBIBLE: u64 = 1 << 1;
    pub const USUARIO: u64 = 1 << 2;
    pub const PWT: u64 = 1 << 3;
    pub const PCD: u64 = 1 << 4;
    pub const PAT_4K: u64 = 1 << 7;
    pub const NO_EJECUTAR: u64 = 1 << 63;
    pub const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
}
use bits::*;

/// Primera dirección física del invitado que la tabla no cubre (48 bits).
pub const LIMITE_INVITADO: u64 = 1 << 48;

const ENTRADAS: usize = 512;
type Tabla = [AtomicU64; ENTRADAS];

/// Entrada intermedia: presente, escribible, de usuario; el control va en la hoja.
const INTERMEDIA: u64 = PRESENTE | ESCRIBIBLE | USUARIO;

fn tabla(dir: DirFisica) -> &'static Tabla {
    // SEGURIDAD: `dir` es una página de tabla reservada por esta pieza (RAM
    // del mapa directo, alineada a 4 KiB) que vive mientras la tabla anidada
    // exista; sus entradas son atómicas porque el procesador las lee y marca
    // accedida y sucia mientras el invitado corre.
    unsafe { &*fisica_a_virtual(dir).cast::<Tabla>() }
}

fn indice(gpa: u64, nivel: u32) -> usize {
    ((gpa >> (12 + 9 * nivel)) & 0x1FF) as usize
}

/// Bits de caché de una hoja para `cache`, con la PAT del anfitrión.
fn bits_cache(cache: Cache) -> u64 {
    let indice = match cache {
        Cache::Normal => pat::INDICE_NORMAL,
        Cache::CombinarEscrituras => pat::INDICE_COMBINAR,
        Cache::SinCache => pat::INDICE_SIN_CACHE,
        Cache::EscrituraDirecta => pat::INDICE_ESCRITURA_DIRECTA,
    };
    let mut b = 0;
    if indice & 1 != 0 {
        b |= PWT;
    }
    if indice & 2 != 0 {
        b |= PCD;
    }
    if indice & 4 != 0 {
        b |= PAT_4K;
    }
    b
}

/// Hoja para `fisica` con `permisos` (`mapeo::LEER|ESCRIBIR|EJECUTAR`) y `cache`.
pub fn hoja(fisica: DirFisica, permisos: u32, cache: Cache) -> u64 {
    let mut entrada = (fisica.0 & DIRECCION) | PRESENTE | USUARIO | bits_cache(cache);
    if permisos & mapeo::ESCRIBIR != 0 {
        entrada |= ESCRIBIBLE;
    }
    if permisos & mapeo::EJECUTAR == 0 {
        entrada |= NO_EJECUTAR;
    }
    entrada
}

/// Indica si una hoja permite el acceso que pide un fallo.
pub fn hoja_permite(entrada: u64, escritura: bool, ejecucion: bool) -> bool {
    entrada & PRESENTE != 0
        && (!escritura || entrada & ESCRIBIBLE != 0)
        && (!ejecucion || entrada & NO_EJECUTAR == 0)
}

/// Tabla anidada. No es `Sync` por sí misma: la protege el cerrojo de la
/// memoria de su máquina; el procesador la recorre en paralelo, por eso las
/// entradas son atómicas y una entrada nueva se publica ya completa.
pub struct TablaAnidada {
    raiz: DirFisica,
    grupo: Arc<Grupo>,
    paginas: u64,
}

impl TablaAnidada {
    /// Tabla vacía (solo la raíz), cargada a `grupo`.
    pub fn nueva(grupo: Arc<Grupo>) -> Result<TablaAnidada, Error> {
        let raiz = reservar_tabla(&grupo)?;
        Ok(TablaAnidada { raiz, grupo, paginas: 1 })
    }

    /// Raíz para N_CR3.
    pub fn raiz(&self) -> DirFisica {
        self.raiz
    }

    /// Instala la hoja `entrada` para la página del invitado `gpa`, creando
    /// las tablas intermedias que falten. Reemplaza lo que hubiera (quien
    /// llama solo instala sobre entradas vacías o equivalentes).
    pub fn instalar(&mut self, gpa: u64, entrada: u64) -> Result<(), Error> {
        if gpa >= LIMITE_INVITADO || gpa % PAGINA != 0 {
            return Err(Error::FueraDeRango);
        }
        let mut actual = self.raiz;
        for nivel in (1..=3).rev() {
            let ranura = &tabla(actual)[indice(gpa, nivel)];
            let valor = ranura.load(Ordering::Acquire);
            actual = if valor & PRESENTE != 0 {
                DirFisica(valor & DIRECCION)
            } else {
                let nueva = reservar_tabla(&self.grupo)?;
                self.paginas += 1;
                ranura.store(nueva.0 | INTERMEDIA, Ordering::Release);
                nueva
            };
        }
        tabla(actual)[indice(gpa, 0)].store(entrada, Ordering::Release);
        Ok(())
    }

    /// Hoja de `gpa` (0 si no hay).
    pub fn consultar(&self, gpa: u64) -> u64 {
        if gpa >= LIMITE_INVITADO {
            return 0;
        }
        let mut actual = self.raiz;
        for nivel in (1..=3).rev() {
            let valor = tabla(actual)[indice(gpa, nivel)].load(Ordering::Acquire);
            if valor & PRESENTE == 0 {
                return 0;
            }
            actual = DirFisica(valor & DIRECCION);
        }
        tabla(actual)[indice(gpa, 0)].load(Ordering::Acquire)
    }

    /// Quita la hoja de `gpa`. Devuelve si estaba presente. El TLB del
    /// invitado lo vacía la máquina antes de soltar la página.
    pub fn quitar(&mut self, gpa: u64) -> bool {
        if gpa >= LIMITE_INVITADO {
            return false;
        }
        let mut actual = self.raiz;
        for nivel in (1..=3).rev() {
            let valor = tabla(actual)[indice(gpa, nivel)].load(Ordering::Acquire);
            if valor & PRESENTE == 0 {
                return false;
            }
            actual = DirFisica(valor & DIRECCION);
        }
        tabla(actual)[indice(gpa, 0)].swap(0, Ordering::AcqRel) & PRESENTE != 0
    }

    fn liberar_nivel(&mut self, dir: DirFisica, nivel: u32) {
        if nivel > 0 {
            for ranura in tabla(dir).iter() {
                let valor = ranura.load(Ordering::Acquire);
                if valor & PRESENTE != 0 {
                    self.liberar_nivel(DirFisica(valor & DIRECCION), nivel - 1);
                }
            }
        }
        fisica::liberar_pagina(dir);
        self.grupo.descargar_memoria(PAGINA);
        self.paginas -= 1;
    }
}

impl Drop for TablaAnidada {
    /// Libera todas las tablas. Solo se suelta cuando ningún procesador
    /// virtual de la máquina existe: ningún TLB puede volver a usar sus
    /// traducciones sin vaciarse (los ASID no se repiten sin vaciar).
    fn drop(&mut self) {
        let raiz = self.raiz;
        self.liberar_nivel(raiz, 3);
        assert!(self.paginas == 0, "virtualizacion: la tabla anidada perdió la cuenta de sus páginas");
    }
}

fn reservar_tabla(grupo: &Arc<Grupo>) -> Result<DirFisica, Error> {
    grupo.cargar_memoria(PAGINA)?;
    match fisica::reservar_pagina_cero() {
        Ok(dir) => {
            fisica::cambiar_estado(dir, 1, EstadoMarco::TablasPaginas);
            Ok(dir)
        }
        Err(error) => {
            grupo.descargar_memoria(PAGINA);
            Err(error)
        }
    }
}
