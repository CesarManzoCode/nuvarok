//! Almacenamiento USB, lo que no depende de cómo viaja la orden.
//!
//! - `transporte`: el trait con que un protocolo (BOT, CBI, UAS) lleva órdenes.
//! - `bot`: Bulk-Only, que usan los dos módulos.
//! - `almacen`: `Almacen`, el `ControladorAlmacenamiento` sobre un transporte.
//! - `puentes`: órdenes ATA a través de un puente USB-SATA.
//! - `modo`: a qué aparatos hay que cambiar de modo o preparar, y con qué.
//! - `rarezas`: lo que cada aparato hace mal.

#![no_std]

extern crate alloc;

pub mod almacen;
pub mod bot;
pub mod modo;
pub mod modo_tabla;
pub mod puentes;
pub mod rarezas;
pub mod transporte;

pub use almacen::Almacen;
pub use puentes::Puente;
pub use rarezas::Rarezas;
pub use transporte::{Hecha, Transporte};
