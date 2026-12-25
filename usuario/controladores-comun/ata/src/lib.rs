//! ATA para controladores de almacenamiento: las órdenes, el FIS que las lleva y
//! la lectura de lo que contestan. No toca ningún aparato.
//!
//! - `identificar`: las órdenes de un disco, su FIS e IDENTIFY DEVICE. Se puede
//!   usar directo desde la raíz (`ata::interpretar`).
//! - `mas`: lo demás de IDENTIFY (energía, WWN, ATAPI), el descarte y los FIS de
//!   órdenes sueltas.
//! - `smart`: SMART y las estadísticas del aparato, leídas como `Salud`.

#![no_std]

extern crate alloc;

pub mod identificar;
pub mod mas;
pub mod smart;

pub use identificar::*;
