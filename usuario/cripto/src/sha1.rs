//! SHA-1 (FIPS 180-4). Ya no sirve contra colisiones; está porque los volúmenes LUKS1
//! hechos con versiones antiguas lo usan en PBKDF2, donde no se buscan colisiones.

use crate::resumen::{Acumulador, Resumen};

const INICIAL: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];

fn comprimir(h: &mut [u32; 5], bloque: &[u8; 64]) {
    let mut w = [0u32; 80];
    for (palabra, b) in w.iter_mut().zip(bloque.chunks_exact(4)) {
        *palabra = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *h;
    for (i, palabra) in w.iter().enumerate() {
        let (f, k) = match i {
            0..20 => ((b & c) | (!b & d), 0x5a827999),
            20..40 => (b ^ c ^ d, 0x6ed9eba1),
            40..60 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6u32),
        };
        let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*palabra);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (estado, v) in h.iter_mut().zip([a, b, c, d, e]) {
        *estado = estado.wrapping_add(v);
    }
}

/// SHA-1 incremental.
#[derive(Clone)]
pub struct Sha1 {
    h: [u32; 5],
    acumulado: Acumulador<64>,
}

impl Resumen for Sha1 {
    const LARGO: usize = 20;
    const BLOQUE: usize = 64;

    fn nuevo() -> Sha1 {
        Sha1 { h: INICIAL, acumulado: Acumulador::nuevo() }
    }

    fn agregar(&mut self, datos: &[u8]) {
        let h = &mut self.h;
        self.acumulado.agregar(datos, |b| comprimir(h, b));
    }

    fn terminar_en(mut self, salida: &mut [u8]) {
        let h = &mut self.h;
        self.acumulado.terminar(8, |b| comprimir(h, b));
        for (destino, palabra) in salida[..Self::LARGO].chunks_exact_mut(size_of::<u32>()).zip(self.h) {
            destino.copy_from_slice(&palabra.to_be_bytes());
        }
    }
}

/// El SHA-1 de `datos`.
pub fn sha1(datos: &[u8]) -> [u8; 20] {
    let mut r = Sha1::nuevo();
    r.agregar(datos);
    let mut salida = [0u8; 20];
    r.terminar_en(&mut salida);
    salida
}
