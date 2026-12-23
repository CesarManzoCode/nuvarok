//! AES-GCM (NIST SP 800-38D) con nonce de 12 bytes. GHASH se calcula en tiempo
//! constante, sin tablas: cada factor se parte en cuatro peines de un bit de
//! cada cuatro, para que los acarreos de la multiplicación entera no lleguen
//! al siguiente bit del mismo peine.

use crate::ErrorCripto;
use crate::aes::Aes;

/// Bytes de la etiqueta.
pub const ETIQUETA: usize = 16;

/// Los 64 bits bajos del producto sin acarreo.
fn producto_bajo(x: u64, y: u64) -> u64 {
    const PEINE: u64 = 0x1111_1111_1111_1111;
    let mut z = [0u64; 4];
    for i in 0..4 {
        for j in 0..4 {
            z[(i + j) % 4] ^= (x & (PEINE << i)).wrapping_mul(y & (PEINE << j));
        }
    }
    let mut r = 0;
    for (i, z) in z.iter().enumerate() {
        r |= z & (PEINE << i);
    }
    r
}

/// (bajo, alto) del producto sin acarreo; el alto sale de multiplicar los
/// factores con los bits al revés.
fn producto(x: u64, y: u64) -> (u64, u64) {
    (producto_bajo(x, y), producto_bajo(x.reverse_bits(), y.reverse_bits()).reverse_bits() >> 1)
}

/// El producto en GF(2^128) como lo define GCM, con los bits reflejados:
/// `[alto, bajo]` de los 16 bytes leídos en orden de red.
fn multiplicar(a: [u64; 2], b: [u64; 2]) -> [u64; 2] {
    let (a1, a0, b1, b0) = (a[0], a[1], b[0], b[1]);
    let (z0l, z0h) = producto(a0, b0);
    let (z1l, z1h) = producto(a1, b1);
    let (mut z2l, mut z2h) = producto(a0 ^ a1, b0 ^ b1);
    z2l ^= z0l ^ z1l;
    z2h ^= z0h ^ z1h;
    let mut v = [z0l, z0h ^ z2l, z1l ^ z2h, z1h];
    v[3] = (v[3] << 1) | (v[2] >> 63);
    v[2] = (v[2] << 1) | (v[1] >> 63);
    v[1] = (v[1] << 1) | (v[0] >> 63);
    v[0] <<= 1;
    // Reducción por x^128 + x^7 + x^2 + x + 1.
    for i in 0..2 {
        let x = v[i];
        v[i + 2] ^= x ^ (x >> 1) ^ (x >> 2) ^ (x >> 7);
        v[i + 1] ^= (x << 63) ^ (x << 62) ^ (x << 57);
    }
    [v[3], v[2]]
}

fn a_palabras(b: &[u8; 16]) -> [u64; 2] {
    let n = u128::from_be_bytes(*b);
    [(n >> 64) as u64, n as u64]
}

/// Una clave AES-GCM de 16, 24 o 32 bytes.
pub struct Gcm {
    aes: Aes,
    h: [u64; 2],
}

impl Gcm {
    pub fn nuevo(clave: &[u8]) -> Result<Gcm, ErrorCripto> {
        let aes = Aes::nuevo(clave)?;
        let mut h = [0u8; 16];
        aes.cifrar_bloque(&mut h);
        Ok(Gcm { aes, h: a_palabras(&h) })
    }

    fn absorber(&self, y: &mut [u64; 2], datos: &[u8]) {
        for parte in datos.chunks(16) {
            let mut b = [0u8; 16];
            b[..parte.len()].copy_from_slice(parte);
            let w = a_palabras(&b);
            *y = multiplicar([y[0] ^ w[0], y[1] ^ w[1]], self.h);
        }
    }

    fn etiqueta(&self, nonce: &[u8; 12], aad: &[u8], cifrado: &[u8]) -> [u8; 16] {
        let mut y = [0u64; 2];
        self.absorber(&mut y, aad);
        self.absorber(&mut y, cifrado);
        let largos = [(aad.len() as u64).wrapping_mul(8), (cifrado.len() as u64).wrapping_mul(8)];
        y = multiplicar([y[0] ^ largos[0], y[1] ^ largos[1]], self.h);
        let mut j = [0u8; 16];
        j[..12].copy_from_slice(nonce);
        j[15] = 1;
        self.aes.cifrar_bloque(&mut j);
        let s = ((u128::from(y[0]) << 64) | u128::from(y[1])) ^ u128::from_be_bytes(j);
        s.to_be_bytes()
    }

    fn contador(&self, nonce: &[u8; 12], datos: &mut [u8]) {
        let mut n = 2u32;
        for parte in datos.chunks_mut(256) {
            let mut k = [0u8; 256];
            for b in k.as_chunks_mut::<16>().0 {
                b[..12].copy_from_slice(nonce);
                b[12..].copy_from_slice(&n.to_be_bytes());
                n = n.wrapping_add(1);
            }
            self.aes.cifrar_bloques(&mut k);
            for (d, k) in parte.iter_mut().zip(k) {
                *d ^= k;
            }
        }
    }

    /// Cifra `datos` en su sitio y devuelve la etiqueta.
    pub fn cifrar(&self, nonce: &[u8; 12], aad: &[u8], datos: &mut [u8]) -> [u8; ETIQUETA] {
        self.contador(nonce, datos);
        self.etiqueta(nonce, aad, datos)
    }

    /// Descifra en su sitio si la etiqueta es la que corresponde; si no, no
    /// toca nada y devuelve `false`.
    pub fn descifrar(&self, nonce: &[u8; 12], aad: &[u8], datos: &mut [u8], marca: &[u8]) -> bool {
        if !crate::igual_constante(&self.etiqueta(nonce, aad, datos), marca) {
            return false;
        }
        self.contador(nonce, datos);
        true
    }
}
