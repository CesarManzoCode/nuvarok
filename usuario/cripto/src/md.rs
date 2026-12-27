//! MD4 y MD5 (RFC 1320 y 1321). Los dos están rotos: solo están porque
//! MSCHAPv2 deriva de MD4 y el intercambio de claves de WPA (el de TKIP) firma
//! con HMAC-MD5.

use crate::resumen::{Acumulador, Resumen};

const INICIAL: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];

/// `floor(2^32 · |sen(i + 1)|)`.
const K5: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

const GIROS5: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
const GIROS4: [[u32; 4]; 3] = [[3, 7, 11, 19], [3, 5, 9, 13], [3, 9, 11, 15]];
/// El orden de las palabras en la tercera vuelta de MD4.
const ORDEN4: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];

fn palabras(bloque: &[u8; 64]) -> [u32; 16] {
    let mut m = [0u32; 16];
    for (p, b) in m.iter_mut().zip(bloque.as_chunks::<4>().0) {
        *p = u32::from_le_bytes(*b);
    }
    m
}

fn acumular(h: &mut [u32; 4], v: [u32; 4]) {
    for (e, v) in h.iter_mut().zip(v) {
        *e = e.wrapping_add(v);
    }
}

fn comprimir5(h: &mut [u32; 4], bloque: &[u8; 64]) {
    let m = palabras(bloque);
    let [mut a, mut b, mut c, mut d] = *h;
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let t = a.wrapping_add(f).wrapping_add(K5[i]).wrapping_add(m[g]);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(t.rotate_left(GIROS5[i / 16][i % 4]));
    }
    acumular(h, [a, b, c, d]);
}

fn comprimir4(h: &mut [u32; 4], bloque: &[u8; 64]) {
    let m = palabras(bloque);
    let [mut a, mut b, mut c, mut d] = *h;
    for i in 0..48 {
        let (f, g, k) = match i / 16 {
            0 => ((b & c) | (!b & d), i, 0),
            1 => ((b & c) | (b & d) | (c & d), (i % 4) * 4 + (i % 16) / 4, 0x5a827999),
            _ => (b ^ c ^ d, ORDEN4[i % 16], 0x6ed9eba1u32),
        };
        let t = a.wrapping_add(f).wrapping_add(k).wrapping_add(m[g]).rotate_left(GIROS4[i / 16][i % 4]);
        a = d;
        d = c;
        c = b;
        b = t;
    }
    acumular(h, [a, b, c, d]);
}

macro_rules! resumen_md {
    ($nombre:ident, $comprimir:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone)]
        pub struct $nombre {
            h: [u32; 4],
            total: u64,
            acumulado: Acumulador<64>,
        }

        impl Resumen for $nombre {
            const LARGO: usize = 16;
            const BLOQUE: usize = 64;

            fn nuevo() -> $nombre {
                $nombre { h: INICIAL, total: 0, acumulado: Acumulador::nuevo() }
            }

            fn agregar(&mut self, datos: &[u8]) {
                self.total = self.total.wrapping_add(datos.len() as u64);
                let h = &mut self.h;
                self.acumulado.agregar(datos, |b| $comprimir(h, b));
            }

            fn terminar_en(mut self, salida: &mut [u8]) {
                // El largo va al revés que en los SHA: el relleno se arma aquí.
                let bits = self.total.wrapping_mul(8).to_le_bytes();
                let ocupado = (self.total % 64) as usize;
                let ceros = if ocupado < 56 { 56 - ocupado } else { 120 - ocupado };
                let mut relleno = [0u8; 72];
                relleno[0] = 0x80;
                relleno[ceros..ceros + 8].copy_from_slice(&bits);
                self.agregar(&relleno[..ceros + 8]);
                for (destino, p) in salida[..Self::LARGO].chunks_exact_mut(4).zip(self.h) {
                    destino.copy_from_slice(&p.to_le_bytes());
                }
            }
        }
    };
}

resumen_md!(Md4, comprimir4, "MD4 incremental.");
resumen_md!(Md5, comprimir5, "MD5 incremental.");

fn de_una<R: Resumen>(partes: &[&[u8]]) -> [u8; 16] {
    let mut r = R::nuevo();
    for p in partes {
        r.agregar(p);
    }
    let mut salida = [0u8; 16];
    r.terminar_en(&mut salida);
    salida
}

/// El MD4 de la unión de las `partes`.
pub fn md4(partes: &[&[u8]]) -> [u8; 16] {
    de_una::<Md4>(partes)
}

/// El MD5 de la unión de las `partes`.
pub fn md5(partes: &[&[u8]]) -> [u8; 16] {
    de_una::<Md5>(partes)
}

/// HMAC-MD5 de la unión de las `partes`.
pub fn hmac_md5(clave: &[u8], partes: &[&[u8]]) -> [u8; 16] {
    let mut h = crate::hmac::Hmac::<Md5>::nuevo(clave);
    for p in partes {
        h.agregar(p);
    }
    let mut salida = [0u8; 16];
    h.terminar_en(&mut salida);
    salida
}
