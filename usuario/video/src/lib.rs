//! Manejador de video de modo usuario para la gráfica Radeon integrada.
//! Declaración: `docs/declaraciones/video.md`.

#![no_std]

extern crate alloc;

pub mod dibujo;
pub mod edid;
pub mod infoframe;
pub mod atom;
pub mod aceleracion;
pub mod gpu;
pub mod audio;
pub mod interfaz;
pub mod pantalla;
pub mod tiempos;

use biblioteca::{Canal, Error};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "video";

/// Corre el servicio en el hilo que lo llama.
pub fn servir(_canal: Canal) -> i64 {
    -(Error::NoSoportado as i64)
}
