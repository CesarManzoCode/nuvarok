//! SCSI para controladores de almacenamiento: armar órdenes, leer lo que
//! contestan y traducir sus errores. No toca ningún aparato: la orden viaja como
//! la lleve cada controlador (USB, SAS, UFS, ATAPI…).
//!
//! - `cdb`: las órdenes de todo aparato (SPC) y las de disco (SBC).
//! - `mmc`: las de ópticas, y la lectura de sus respuestas.
//! - `ssc`: las de cintas.
//! - `datos`: INQUIRY, páginas VPD, capacidad, modo, registros y LUN.
//! - `sentido`: los datos de sentido y su traducción a `ClaseFallo`.
//! - `unidad`: lo que hace un controlador completo con todo eso: `descubrir` una
//!   unidad, `traducir` una orden del servicio e `interpretar` su resultado.
//!
//! Todo número de más de un byte va en SCSI con el byte alto primero. Lo que
//! viene del aparato se lee con `be16`, `be24`, `be32` y `be64`, que dan 0 si la
//! respuesta llegó más corta.

#![no_std]

extern crate alloc;

pub mod cdb;
pub mod crudo;
pub mod datos;
pub mod mmc;
pub mod sentido;
pub mod ssc;
pub mod unidad;

pub use cdb::Cdb;
pub use sentido::Sentido;
pub use unidad::{Accion, Comando, Ejecutor, Rarezas, Resultado, Traslado, UnidadScsi};

/// Byte de estado con que termina una orden (SAM).
pub mod estado {
    pub const BIEN: u8 = 0x00;
    /// Hay datos de sentido.
    pub const REVISAR: u8 = 0x02;
    pub const CONDICION_CUMPLIDA: u8 = 0x04;
    pub const OCUPADO: u8 = 0x08;
    pub const RESERVADA: u8 = 0x18;
    pub const COLA_LLENA: u8 = 0x28;
    pub const ACA_ACTIVA: u8 = 0x30;
    pub const ABORTADA: u8 = 0x40;

    pub fn nombre(estado: u8) -> &'static str {
        match estado {
            BIEN => "GOOD",
            REVISAR => "CHECK CONDITION",
            CONDICION_CUMPLIDA => "CONDITION MET",
            OCUPADO => "BUSY",
            RESERVADA => "RESERVATION CONFLICT",
            COLA_LLENA => "TASK SET FULL",
            ACA_ACTIVA => "ACA ACTIVE",
            ABORTADA => "TASK ABORTED",
            _ => "estado desconocido",
        }
    }
}

/// Un byte de la respuesta; 0 si no llegó.
pub fn byte(b: &[u8], d: usize) -> u8 {
    b.get(d).copied().unwrap_or(0)
}

pub fn be16(b: &[u8], d: usize) -> u16 {
    u16::from_be_bytes([byte(b, d), byte(b, d.saturating_add(1))])
}

pub fn be24(b: &[u8], d: usize) -> u32 {
    u32::from(byte(b, d)) << 16 | u32::from(be16(b, d.saturating_add(1)))
}

pub fn be32(b: &[u8], d: usize) -> u32 {
    u32::from(be16(b, d)) << 16 | u32::from(be16(b, d.saturating_add(2)))
}

pub fn be64(b: &[u8], d: usize) -> u64 {
    u64::from(be32(b, d)) << 32 | u64::from(be32(b, d.saturating_add(4)))
}
