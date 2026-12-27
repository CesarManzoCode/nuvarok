//! Lo que comparten los controladores virtio del lado del huésped (virtio 1.3):
//! la negociación, la configuración del aparato y las colas, divididas y
//! empacadas. El transporte (`virtio-pci`, `virtio-mmio`) lo pone quien entrega
//! el `AparatoVirtio`.
//!
//! Declaración: `docs/declaraciones/comun-virtio.md`.

#![no_std]

extern crate alloc;

pub mod cola;

use alloc::format;

use controlador::buses::virtio::AparatoVirtio;
use controlador::{Causa, Fallo};

pub use cola::{Cola, Trozo, Usado};

/// Características del transporte y de las colas (virtio 1.3, sección 6).
pub mod f {
    pub const INDIRECTOS: u64 = 1 << 28;
    pub const INDICE_DE_SUCESO: u64 = 1 << 29;
    pub const VERSION_1: u64 = 1 << 32;
    /// El aparato pasa por las traducciones de la plataforma (IOMMU).
    pub const PLATAFORMA: u64 = 1 << 33;
    pub const EMPACADA: u64 = 1 << 34;
    pub const ORDEN_DE_PLATAFORMA: u64 = 1 << 36;
    pub const REINICIO_DE_COLA: u64 = 1 << 40;

    /// Las que acepta esta biblioteca por cualquier controlador.
    pub const DE_TRANSPORTE: u64 =
        INDIRECTOS | INDICE_DE_SUCESO | VERSION_1 | PLATAFORMA | EMPACADA | ORDEN_DE_PLATAFORMA | REINICIO_DE_COLA;
}

/// Reinicia el aparato y acuerda las características: las del transporte más las
/// `deseadas` que ofrezca. Sin alguna de las `requeridas`, falla. Devuelve las
/// acordadas; sin `f::VERSION_1` el aparato es de los antiguos.
pub fn negociar(aparato: &dyn AparatoVirtio, deseadas: u64, requeridas: u64) -> Result<u64, Fallo> {
    aparato.reiniciar()?;
    let ofrece = aparato.ofrece();
    let aceptadas = ofrece & (deseadas | requeridas | f::DE_TRANSPORTE);
    if aceptadas & requeridas != requeridas {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("el aparato virtio no ofrece lo necesario: faltan {:#x} de lo que ofrece {:#x}", requeridas & !ofrece, ofrece),
        ));
    }
    aparato.aceptar(aceptadas)?;
    Ok(aceptadas)
}

pub fn config8(aparato: &dyn AparatoVirtio, d: usize) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    aparato.leer_config(d, &mut b)?;
    Ok(b[0])
}

pub fn config16(aparato: &dyn AparatoVirtio, d: usize) -> Result<u16, Fallo> {
    let mut b = [0u8; 2];
    aparato.leer_config(d, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

pub fn config32(aparato: &dyn AparatoVirtio, d: usize) -> Result<u32, Fallo> {
    let mut b = [0u8; 4];
    aparato.leer_config(d, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

pub fn config64(aparato: &dyn AparatoVirtio, d: usize) -> Result<u64, Fallo> {
    let mut b = [0u8; 8];
    aparato.leer_config(d, &mut b)?;
    Ok(u64::from_le_bytes(b))
}
