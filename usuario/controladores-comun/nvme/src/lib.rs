//! NVMe sobre PCIe, de la 1.0 a la 2.0, entero: quien lo usa solo pone el
//! `Enlace`, que es cómo se llega a los registros y a las interrupciones. Para un
//! aparato PCI normal es `EnlacePci`; un controlador que esconde sus discos (VMD,
//! RST) pone el suyo.
//!
//! - `datos`: registros, órdenes y estructuras que contesta el aparato.
//! - `estados`: los estados con que termina una orden y su traducción.
//! - `rarezas`: qué hacen mal algunos modelos.
//! - `enlace`: el camino hasta el aparato.
//! - `cola`: un par de colas de órdenes y de terminaciones.
//! - `controlador`: encender, configurar, apagar, dormir y recuperarse.
//! - `espacios`: los espacios de nombres como unidades del servicio `disco`.
//! - `ordenes`: de una orden del servicio a una de NVMe, y de vuelta.
//!
//! Todo número va con el byte bajo primero. Lo que viene del aparato se lee con
//! `le16`, `le32`, `le64` y `le128`, que dan 0 si se salen de lo que llegó.

#![no_std]

extern crate alloc;

mod cola;
mod controlador;
pub mod datos;
pub mod enlace;
mod espacios;
pub mod estados;
mod ordenes;
pub mod rarezas;

pub use crate::controlador::Nvme;
pub use enlace::{Enlace, EnlacePci};
pub use rarezas::Rarezas;

fn trozo<const N: usize>(b: &[u8], d: usize) -> [u8; N] {
    b.get(d..).and_then(|b| b.first_chunk::<N>()).copied().unwrap_or([0; N])
}

pub fn byte(b: &[u8], d: usize) -> u8 {
    b.get(d).copied().unwrap_or(0)
}

pub fn le16(b: &[u8], d: usize) -> u16 {
    u16::from_le_bytes(trozo(b, d))
}

pub fn le32(b: &[u8], d: usize) -> u32 {
    u32::from_le_bytes(trozo(b, d))
}

pub fn le64(b: &[u8], d: usize) -> u64 {
    u64::from_le_bytes(trozo(b, d))
}

pub fn le128(b: &[u8], d: usize) -> u128 {
    u128::from_le_bytes(trozo(b, d))
}
