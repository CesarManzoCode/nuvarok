//! La lógica de los programas con ventana que no necesita ventana: el texto
//! del editor, las rutas y el orden de la lista de archivos, y las claves
//! protegidas. `inicio` la prueba. Declaración: `docs/declaraciones/aplicaciones.md`.

#![no_std]

extern crate alloc;

pub mod protegidas;
pub mod rutas;
pub mod texto;
