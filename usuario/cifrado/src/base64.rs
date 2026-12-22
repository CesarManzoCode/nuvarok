//! Base64 (RFC 4648), como lo guarda el JSON de LUKS2.

use alloc::string::String;
use alloc::vec::Vec;

const LETRAS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn codificar(datos: &[u8]) -> String {
    let mut s = String::new();
    for grupo in datos.chunks(3) {
        let mut n = 0u32;
        for i in 0..3 {
            n = (n << 8) | u32::from(*grupo.get(i).unwrap_or(&0));
        }
        for i in 0..4 {
            s.push(if i <= grupo.len() { LETRAS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    s
}

pub(crate) fn descodificar(texto: &str) -> Option<Vec<u8>> {
    let mut salida = Vec::new();
    let (mut n, mut bits) = (0u32, 0u32);
    for c in texto.trim_end_matches('=').bytes() {
        let v = LETRAS.iter().position(|l| *l == c)? as u32;
        n = (n << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            salida.push((n >> bits) as u8);
        }
    }
    Some(salida)
}
