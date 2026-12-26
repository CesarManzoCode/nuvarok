//! AES-CMAC (RFC 4493 y NIST SP 800-38B) con claves de 128 bits.

use crate::aes::{Aes, BLOQUE};
use crate::ErrorCripto;

/// `x · 2` en GF(2^128), sin saltos que dependan del valor.
fn doblar(b: &[u8; BLOQUE]) -> [u8; BLOQUE] {
    let v = u128::from_be_bytes(*b);
    let acarreo = 0u128.wrapping_sub(v >> 127);
    ((v << 1) ^ (acarreo & 0x87)).to_be_bytes()
}

/// El código de autenticación de `partes` puestas una detrás de otra, con los
/// bytes en el orden del RFC (el más significativo primero).
pub fn cmac(clave: &[u8; 16], partes: &[&[u8]]) -> Result<[u8; 16], ErrorCripto> {
    let aes = Aes::nuevo(clave)?;
    let mut l = [0u8; BLOQUE];
    aes.cifrar_bloque(&mut l);
    let mut k1 = doblar(&l);
    let mut k2 = doblar(&k1);
    let mut x = [0u8; BLOQUE];
    // El último bloque se guarda hasta saber que es el último.
    let mut pendiente = [0u8; BLOQUE];
    let mut hay = 0usize;
    for parte in partes {
        let mut resto = *parte;
        while !resto.is_empty() {
            if hay == BLOQUE {
                for (x, p) in x.iter_mut().zip(&pendiente) {
                    *x ^= p;
                }
                aes.cifrar_bloque(&mut x);
                hay = 0;
            }
            let n = (BLOQUE - hay).min(resto.len());
            let (este, sigue) = resto.split_at(n);
            pendiente[hay..hay + n].copy_from_slice(este);
            hay += n;
            resto = sigue;
        }
    }
    let subclave = if hay == BLOQUE {
        &k1
    } else {
        pendiente[hay..].fill(0);
        pendiente[hay] = 0x80;
        &k2
    };
    for ((x, p), k) in x.iter_mut().zip(&pendiente).zip(subclave) {
        *x ^= p ^ k;
    }
    aes.cifrar_bloque(&mut x);
    crate::borrar(&mut l);
    crate::borrar(&mut k1);
    crate::borrar(&mut k2);
    crate::borrar(&mut pendiente);
    Ok(x)
}
