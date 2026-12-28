//! UDF (OSTA Universal Disk Format, hasta 2.60, sobre ECMA-167), de solo
//! lectura: particiones físicas, virtuales (VAT), con reserva de paquetes y de
//! metadatos. Ver I-104.

#![no_std]

extern crate alloc;

mod formato;
mod volumen;

pub use volumen::{Volumen, montar, reconocer, reconocer_sesion};
