//! La configuración de Nuvarok (D-033): el formato del archivo, el esquema de
//! todas las claves y el servicio que lo aplica. El contrato y el cliente están
//! en `entorno::configuracion`.
//! Declaración: `docs/declaraciones/configuracion.md`.

#![no_std]

extern crate alloc;

pub mod esquema;
pub mod formato;
pub mod servicio;

pub use esquema::texto_inicial;
