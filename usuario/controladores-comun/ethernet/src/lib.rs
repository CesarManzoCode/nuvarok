//! Lo que comparten los módulos de Ethernet y no depende de ningún chip: la
//! dirección MAC, el CRC de los filtros, los búferes de DMA, el PHY por MII,
//! las cabeceras que pide la segmentación TCP y el vigía de cuelgues.

#![no_std]

extern crate alloc;

pub mod buferes;
pub mod cabeceras;
pub mod energia;
pub mod mac;
pub mod mii;
pub mod vigia;

pub use buferes::Buferes;
pub use cabeceras::Cabeceras;
pub use vigia::Vigia;

/// Tramas que se entregan como mucho en un `atender`.
pub const TRAMAS_POR_VUELTA: usize = 256;
/// Cabecera Ethernet, etiqueta VLAN y CRC.
pub const SOBRECARGA: usize = 14 + 4 + 4;
