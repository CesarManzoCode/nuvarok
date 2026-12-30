//! Lo que comparten las piezas propias del sistema (ancla, configuración,
//! instalación, sesión y escritorio): el formato de sus mensajes, un cliente y
//! un servidor generales, y los clientes de cada servicio.
//!
//! Los contratos están aquí y en un solo lugar: el servicio y quien lo usa
//! toman de este crate los números, los cuerpos y los nombres de canal.
//! Declaración: `docs/declaraciones/entorno.md`.

#![no_std]

extern crate alloc;

pub mod ajustes;
pub mod ancla;
pub mod aparatos;
pub mod bloqueo;
pub mod codec;
pub mod configuracion;
pub mod distribuciones;
pub mod grafica;
pub mod integracion;
pub mod linux;
pub mod llamar;
pub mod pantallas;
pub mod servidor;
pub mod sesion;
pub mod sistema;
pub mod terminal;
pub mod ventanas;

pub use codec::{Escritor, Lector};
pub use llamar::{Conexion, Fallo};
pub use sesion::Sesion;
pub use terminal::{Tecla, Terminal};
