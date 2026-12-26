//! Ayudas para las listas de tramos y para leer lo que escribe el firmware.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use controlador::pci::{self, Tramo};

/// Los tramos en trozos que un elemento de lista admite, y que no pasen de `cabe`.
pub fn partir(tramos: &[Tramo], por_elemento: usize, cabe: usize) -> Result<Vec<Tramo>, FalloOrden> {
    let lista = pci::dma::partir(tramos, por_elemento, 0);
    if lista.len() > cabe {
        let texto = format!("la orden pide {} elementos de lista y la controladora admite {}", lista.len(), cabe);
        return Err(FalloOrden::nuevo(ClaseFallo::Argumento, texto));
    }
    Ok(lista)
}

/// Un número de `b` con el byte bajo primero; 0 si no llegó.
pub fn le16(b: &[u8], d: usize) -> u16 {
    u16::from(scsi::byte(b, d)) | u16::from(scsi::byte(b, d.saturating_add(1))) << 8
}

pub fn le32(b: &[u8], d: usize) -> u32 {
    u32::from(le16(b, d)) | u32::from(le16(b, d.saturating_add(2))) << 16
}

pub fn le64(b: &[u8], d: usize) -> u64 {
    u64::from(le32(b, d)) | u64::from(le32(b, d.saturating_add(4))) << 32
}

pub fn poner16(b: &mut [u8], d: usize, v: u16) {
    poner(b, d, &v.to_le_bytes());
}

pub fn poner32(b: &mut [u8], d: usize, v: u32) {
    poner(b, d, &v.to_le_bytes());
}

pub fn poner64(b: &mut [u8], d: usize, v: u64) {
    poner(b, d, &v.to_le_bytes());
}

/// Copia `v` en `b` desde `d`, hasta donde quepa.
pub fn poner(b: &mut [u8], d: usize, v: &[u8]) {
    if let Some(destino) = b.get_mut(d..) {
        let n = destino.len().min(v.len());
        destino[..n].copy_from_slice(&v[..n]);
    }
}
