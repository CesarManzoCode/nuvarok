//! Servicio de memoria de respaldo e intercambio: guarda las páginas anónimas frías y decide la política de memoria.
//! Declaración: `docs/declaraciones/respaldo.md`.

#![no_std]

extern crate alloc;

use biblioteca::{Canal, Error};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "respaldo";

/// Corre el servicio en el hilo que lo llama.
pub fn servir(_canal: Canal) -> i64 {
    -(Error::NoSoportado as i64)
}
