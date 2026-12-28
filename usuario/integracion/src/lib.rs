//! El servicio de integración con la máquina anfitriona (`integracion.elf`):
//! portapapeles compartido, carpetas compartidas, tamaño de la ventana y
//! archivos arrastrados. Sus módulos (familia `integracion`) hablan con cada
//! anfitrión; con `sistema` y el escritorio habla por
//! `entorno::integracion`.

#![no_std]

extern crate alloc;

mod recibir;
mod servicio;

pub use entorno::integracion::NOMBRE_CANAL;
pub use servicio::servir;

/// El de su conexión con el administrador de aparatos.
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";
