//! ISO 9660 (ECMA-119), de solo lectura. Si el volumen trae Rock Ridge se usa
//! (nombres, permisos, dueños, enlaces y aparatos); si no, Joliet (nombres
//! Unicode); si no, los nombres de la norma. Ver I-104.

#![no_std]

extern crate alloc;

mod registro;
mod volumen;

pub use volumen::{Volumen, montar, montar_sesion, reconocer, reconocer_sesion};
