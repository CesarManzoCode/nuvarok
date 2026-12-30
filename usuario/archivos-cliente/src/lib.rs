//! El cliente del servicio de archivos y lo que viaja por sus canales, aparte
//! del servicio: lo usa quien está debajo de él (`red`, del que dependen `usb`
//! y `archivos`) sin cerrar un ciclo de paquetes. Solo depende de `comun` y
//! `biblioteca`. `archivos` reexporta todo en las mismas rutas.
//! Declaración: `docs/declaraciones/archivos-cliente.md`.

#![no_std]

extern crate alloc;

pub mod aparte;
pub mod cliente;
pub mod codec;
pub mod discos;
pub mod protocolo;
pub mod versiones;

pub use aparte::{Anotado, Aparte};
pub use cliente::{Archivo, ArchivoMapeado, Cliente, MontajeExplicado, OpcionesMontar};
pub use protocolo::{ErrorServicio, NOMBRE_CANAL};
