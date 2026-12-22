//! Llamadas del respaldo de la memoria anónima (`Respaldo*`).

use comun::llamadas::Error;

use super::Resultado;
use crate::cpu::MarcoInterrupcion;

pub fn respaldo_crear(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_tomar(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_completar(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_info(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_retirar(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_politica(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_expulsar(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}

pub fn respaldo_excluir(_marco: &mut MarcoInterrupcion) -> Resultado {
    Err(Error::NoSoportado)
}
