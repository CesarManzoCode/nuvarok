//! Lo del intérprete que no toca ningún servicio: el análisis de las órdenes,
//! los comodines, los permisos, el completado y el texto que edita `editar`.
//! Declaración: `docs/declaraciones/interprete.md`.

#![no_std]

extern crate alloc;

pub mod analisis;
pub mod completar;
pub mod documento;
pub mod permisos;
pub mod rutas;
