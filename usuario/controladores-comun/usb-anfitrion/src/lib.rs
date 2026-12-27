//! Lo que comparten los anfitriones USB que reparten ellos el tiempo del bus:
//! EHCI, OHCI y UHCI.
//!
//! Cada módulo implementa `Chip` (sus registros, sus puertos y sus colas en
//! memoria) y `Anfitrion` lo convierte en el `AnfitrionUsb` de la familia:
//! ranuras, puntos, colas de transferencias, búferes, cancelación, detención
//! por error, reinicio y suspensión son iguales para los tres.

#![no_std]

extern crate alloc;

mod anfitrion;
mod chip;
pub mod memoria;
pub mod periodico;

pub use anfitrion::Anfitrion;
pub use chip::{Chip, DatosPunto, Envio, Resultado, Senal, TtPunto, avisar_puerto};
