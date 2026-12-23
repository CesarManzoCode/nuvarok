//! SHA-256 (FIPS 180-4). El único del modo usuario: también lo usa `btrfs` para sus sumas.

use crate::resumen::{Acumulador, Resumen};

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const INICIAL: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

fn comprimir(h: &mut [u32; 8], bloque: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (palabra, b) in w.iter_mut().zip(bloque.chunks_exact(4)) {
        let mut p = [0u8; 4];
        p.copy_from_slice(b);
        *palabra = u32::from_be_bytes(p);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut x] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let elegido = (e & f) ^ (!e & g);
        let t1 = x.wrapping_add(s1).wrapping_add(elegido).wrapping_add(K[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let mayoria = (a & b) ^ (a & c) ^ (b & c);
        x = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(s0.wrapping_add(mayoria));
    }
    for (estado, v) in h.iter_mut().zip([a, b, c, d, e, f, g, x]) {
        *estado = estado.wrapping_add(v);
    }
}

/// SHA-256 incremental.
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    acumulado: Acumulador<64>,
}

impl Resumen for Sha256 {
    const LARGO: usize = 32;
    const BLOQUE: usize = 64;

    fn nuevo() -> Sha256 {
        Sha256 { h: INICIAL, acumulado: Acumulador::nuevo() }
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

/// El SHA-256 de `datos`.
pub fn sha256(datos: &[u8]) -> [u8; 32] {
    let mut r = Sha256::nuevo();
    r.agregar(datos);
    let mut salida = [0u8; 32];
    r.terminar_en(&mut salida);
    salida
}

const INICIAL_224: [u32; 8] = [0xc1059ed8, 0x367cd507, 0x3070dd17, 0xf70e5939, 0xffc00b31, 0x68581511, 0x64f98fa7, 0xbefa4fa4];

/// SHA-224: SHA-256 con otro estado inicial y los primeros 28 bytes.
#[derive(Clone)]
pub struct Sha224(Sha256);

impl Resumen for Sha224 {
    const LARGO: usize = 28;
    const BLOQUE: usize = 64;

    fn nuevo() -> Sha224 {
        Sha224(Sha256 { h: INICIAL_224, acumulado: Acumulador::nuevo() })
    }

    fn agregar(&mut self, datos: &[u8]) {
        self.0.agregar(datos);
    }

    fn terminar_en(self, salida: &mut [u8]) {
        let mut entero = [0u8; 32];
        self.0.terminar_en(&mut entero);
        salida[..Self::LARGO].copy_from_slice(&entero[..Self::LARGO]);
    }
}
