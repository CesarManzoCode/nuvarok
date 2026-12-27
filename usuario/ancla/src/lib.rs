//! El ancla (punto 17, D-008 y D-032): el único programa que tiene el recurso
//! raíz, la conexión del dueño con `archivos` y la escritura en el disco, y el
//! que guarda el super sudo y decide qué se le deja hacer a cada sesión. El
//! contrato y el cliente están en `entorno::ancla`.
//! Declaración: `docs/declaraciones/ancla.md`.

#![no_std]

extern crate alloc;

mod ajustes;
mod discos;
mod llave;
mod opticas;
mod registro;
mod servicio;
mod sesiones;

pub use servicio::{Entregas, servir};
