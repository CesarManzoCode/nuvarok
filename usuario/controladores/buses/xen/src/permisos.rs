//! La tabla de permisos de Xen (versión 1): cada entrada deja que un dominio use
//! una página. El dominio marca en la entrada que la está usando, y entonces no
//! se puede retirar.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering, fence};

use controlador::{Causa, Fallo};

/// Las primeras las reserva Xen (consola, XenStore).
const RESERVADAS: u32 = 8;
const PERMITIR: u32 = 1;
const SOLO_LECTURA: u32 = 1 << 2;
const EN_USO: u32 = 1 << 3 | 1 << 4;

pub struct Permisos {
    base: usize,
    entradas: u32,
    libres: Vec<u32>,
}

impl Permisos {
    /// La tabla de `marcos` páginas mapeada en `base`.
    ///
    /// # Seguridad
    /// `base..base + marcos * 4096` mapeado para leer y escribir mientras exista.
    pub unsafe fn nuevos(base: usize, marcos: usize) -> Permisos {
        let entradas = (marcos * 4096 / 8) as u32;
        Permisos { base, entradas, libres: (RESERVADAS..entradas).rev().collect() }
    }

    fn entrada(&self, referencia: u32) -> (&AtomicU32, &AtomicU32) {
        let en = self.base + referencia as usize * 8;
        // SEGURIDAD: `referencia < entradas` (lo comprueba quien llama); cabecera
        // y marco son dos palabras alineadas que Xen también toca.
        unsafe { (AtomicU32::from_ptr(en as *mut u32), AtomicU32::from_ptr((en + 4) as *mut u32)) }
    }

    pub fn conceder(&mut self, dominio: u16, marco: u64, solo_lectura: bool) -> Result<u32, Fallo> {
        let marco = u32::try_from(marco).map_err(|_| Fallo::nuevo(Causa::Argumento, "una página fuera del alcance de la tabla de Xen"))?;
        let referencia = self.libres.pop().ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan concesiones de Xen"))?;
        let (cabecera, en_marco) = self.entrada(referencia);
        en_marco.store(marco, Ordering::Relaxed);
        fence(Ordering::Release);
        let banderas = PERMITIR | if solo_lectura { SOLO_LECTURA } else { 0 };
        cabecera.store(banderas | u32::from(dominio) << 16, Ordering::Release);
        Ok(referencia)
    }

    /// `false` si el dominio todavía la usa.
    pub fn revocar(&mut self, referencia: u32) -> bool {
        if referencia < RESERVADAS || referencia >= self.entradas || self.libres.contains(&referencia) {
            return true;
        }
        let (cabecera, _) = self.entrada(referencia);
        let mut vista = cabecera.load(Ordering::Acquire);
        for _ in 0..64 {
            if vista & EN_USO != 0 {
                return false;
            }
            match cabecera.compare_exchange(vista, 0, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.libres.push(referencia);
                    return true;
                }
                Err(otra) => vista = otra,
            }
        }
        false
    }

    /// Tras volver a poner la tabla nada queda concedido.
    pub fn olvidar(&mut self) {
        for r in RESERVADAS..self.entradas {
            self.entrada(r).0.store(0, Ordering::Release);
        }
        self.libres = (RESERVADAS..self.entradas).rev().collect();
    }
}
