//! Lo común de los módems USB.
//!
//! - `Tubo`: las transferencias bulk de una interfaz, varias en vuelo.
//! - `Encapsulado`: órdenes por control de la clase CDC (WMC 1.1, 6.2): se
//!   mandan con SEND_ENCAPSULATED_COMMAND, el aparato avisa RESPONSE_AVAILABLE
//!   por el punto de interrupción y la respuesta se pide con
//!   GET_ENCAPSULATED_RESPONSE. Por ahí van MBIM y QMI.
//! - `ModemUsb`: un módem de control encapsulado con datos en bulk.

#![no_std]

extern crate alloc;

pub mod modem_usb;
pub mod tubo;

pub use modem::marco::Marco;
pub use modem_usb::{Encapsulado, ModemUsb};
pub use tubo::Tubo;
