//! Lectura y escritura de estructuras del firmware en búferes de bytes. Todo
//! acceso comprueba los límites: lo que venga corto se lee como cero.

use alloc::vec::Vec;

pub fn u8_en(b: &[u8], d: usize) -> u8 {
    b.get(d).copied().unwrap_or(0)
}

fn trozo<const N: usize>(b: &[u8], d: usize) -> [u8; N] {
    d.checked_add(N).and_then(|f| b.get(d..f)).and_then(|t| t.try_into().ok()).unwrap_or([0; N])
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

pub fn be16(b: &[u8], d: usize) -> u16 {
    u16::from_be_bytes(trozo(b, d))
}

pub fn be32(b: &[u8], d: usize) -> u32 {
    u32::from_be_bytes(trozo(b, d))
}

pub fn be64(b: &[u8], d: usize) -> u64 {
    u64::from_be_bytes(trozo(b, d))
}

fn poner(b: &mut [u8], d: usize, v: &[u8]) {
    if let Some(destino) = d.checked_add(v.len()).and_then(|f| b.get_mut(d..f)) {
        destino.copy_from_slice(v);
    }
}

pub fn pon8(b: &mut [u8], d: usize, v: u8) {
    poner(b, d, &[v]);
}

pub fn pon16(b: &mut [u8], d: usize, v: u16) {
    poner(b, d, &v.to_le_bytes());
}

pub fn pon32(b: &mut [u8], d: usize, v: u32) {
    poner(b, d, &v.to_le_bytes());
}

pub fn pon64(b: &mut [u8], d: usize, v: u64) {
    poner(b, d, &v.to_le_bytes());
}

pub fn pon_bytes(b: &mut [u8], d: usize, v: &[u8]) {
    poner(b, d, v);
}

/// Los bloques de una orden de lectura o escritura: `(escribe, primero, cuántos)`.
pub fn lectura_escritura(cdb: &[u8]) -> Option<(bool, u64, u32)> {
    let largo = |n: usize| cdb.len() >= n;
    match u8_en(cdb, 0) {
        c @ (0x28 | 0x2a) if largo(10) => Some((c == 0x2a, u64::from(be32(cdb, 2)), u32::from(be16(cdb, 7)))),
        c @ (0xa8 | 0xaa) if largo(12) => Some((c == 0xaa, u64::from(be32(cdb, 2)), be32(cdb, 6))),
        c @ (0x88 | 0x8a) if largo(16) => Some((c == 0x8a, be64(cdb, 2), be32(cdb, 10))),
        c @ (0x08 | 0x0a) if largo(6) => {
            let lba = u64::from(be32(cdb, 0) & 0x001f_ffff);
            let n = u32::from(u8_en(cdb, 4));
            Some((c == 0x0a, lba, if n == 0 { 256 } else { n }))
        }
        _ => None,
    }
}

/// Datos de sentido en formato fijo.
pub fn sentido_fijo(clave: u8, asc: u8, ascq: u8) -> Vec<u8> {
    let mut s = alloc::vec![0u8; 18];
    pon8(&mut s, 0, 0x70);
    pon8(&mut s, 2, clave);
    pon8(&mut s, 7, 10);
    pon8(&mut s, 12, asc);
    pon8(&mut s, 13, ascq);
    s
}
