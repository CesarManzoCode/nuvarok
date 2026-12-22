//! Llamadas del ancla: `AnclaInfo`, `AnclaLevantar`, `MsrLeer` y `MsrEscribir`.

use comun::llamadas::Error;

use super::Resultado;
use crate::cpu::MarcoInterrupcion;

pub fn ancla_info(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn ancla_levantar(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn msr_leer(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn msr_escribir(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}
