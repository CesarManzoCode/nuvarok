//! Servicio de capas de bloques: arma cifrado, RAID y volúmenes sobre discos y particiones y los ofrece con el mismo protocolo que el servicio `disco`.
//! Declaración: `docs/declaraciones/capas.md`.

#![no_std]

extern crate alloc;

use biblioteca::{Canal, Error};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "capas";

/// Corre el servicio en el hilo que lo llama.
pub fn servir(_canal: Canal) -> i64 {
    -(Error::NoSoportado as i64)
}
