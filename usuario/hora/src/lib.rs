//! Servicio de sincronización de la hora por red (NTP).
//! Declaración: `docs/declaraciones/hora.md`.

#![no_std]

extern crate alloc;

use biblioteca::{Canal, Error};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "hora";

/// Corre el servicio en el hilo que lo llama.
pub fn servir(_canal: Canal) -> i64 {
    -(Error::NoSoportado as i64)
}
