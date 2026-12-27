//! Lectura y escritura de enteros en datos ajenos: nada se sale ni hace pánico.

use alloc::string::String;
use alloc::vec::Vec;

pub fn u16_le(d: &[u8], en: usize) -> Option<u16> {
    d.get(en..en.checked_add(2)?)?.try_into().ok().map(u16::from_le_bytes)
}

pub fn u32_le(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

pub fn u64_le(d: &[u8], en: usize) -> Option<u64> {
    d.get(en..en.checked_add(8)?)?.try_into().ok().map(u64::from_le_bytes)
}

pub fn u16_be(d: &[u8], en: usize) -> Option<u16> {
    d.get(en..en.checked_add(2)?)?.try_into().ok().map(u16::from_be_bytes)
}

pub fn u32_be(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en.checked_add(4)?)?.try_into().ok().map(u32::from_be_bytes)
}

/// El trozo `[en, en+largo)`, o `None`.
pub fn trozo(d: &[u8], en: usize, largo: usize) -> Option<&[u8]> {
    d.get(en..en.checked_add(largo)?)
}

pub fn poner16(v: &mut Vec<u8>, n: u16) {
    v.extend_from_slice(&n.to_le_bytes());
}

pub fn poner32(v: &mut Vec<u8>, n: u32) {
    v.extend_from_slice(&n.to_le_bytes());
}

/// Cambia 4 bytes ya puestos; no hace nada si no caben.
pub fn fijar32(v: &mut [u8], en: usize, n: u32) {
    if let Some(t) = v.get_mut(en..en.saturating_add(4)) {
        t.copy_from_slice(&n.to_le_bytes());
    }
}

pub fn fijar16(v: &mut [u8], en: usize, n: u16) {
    if let Some(t) = v.get_mut(en..en.saturating_add(2)) {
        t.copy_from_slice(&n.to_le_bytes());
    }
}

/// Texto en UTF-16LE (el de MBIM).
pub fn utf16_le(d: &[u8]) -> String {
    char::decode_utf16(d.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])))
        .map(|c| c.unwrap_or('\u{fffd}'))
        .filter(|c| *c != '\0')
        .collect()
}

pub fn a_utf16_le(t: &str) -> Vec<u8> {
    t.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Bytes en hexadecimal, en mayúsculas.
pub fn a_hex(d: &[u8]) -> String {
    const CIFRAS: &[u8; 16] = b"0123456789ABCDEF";
    d.iter().flat_map(|b| [CIFRAS[usize::from(b >> 4)] as char, CIFRAS[usize::from(b & 15)] as char]).collect()
}

/// De hexadecimal (sin espacios) a bytes.
pub fn de_hex(t: &str) -> Option<Vec<u8>> {
    let t = t.as_bytes();
    if t.len() % 2 != 0 {
        return None;
    }
    let cifra = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
    t.chunks_exact(2).map(|p| Some(cifra(p[0])? << 4 | cifra(p[1])?)).collect()
}

/// Los dígitos BCD con el nibble bajo primero (ICCID, números de teléfono).
pub fn bcd_invertido(d: &[u8]) -> String {
    const CIFRAS: &[u8; 16] = b"0123456789*#abcF";
    d.iter()
        .flat_map(|b| [b & 15, b >> 4])
        .take_while(|n| *n != 15)
        .map(|n| CIFRAS[usize::from(n)] as char)
        .collect()
}
