//! BLAKE2b (RFC 7693), sin llave, con resumen de 1 a 64 bytes.
//!
//! Escrito en el proyecto, sin bibliotecas de fuera (D-011). Lo necesita
//! Argon2 (`argon2.rs`), que lo usa para el resumen inicial, para armar los
//! dos primeros bloques de cada carril y para el resumen final. Se comprueba
//! con el vector de RFC 7693 (apéndice A, «abc») en `inicio`.

use alloc::vec::Vec;

/// Bytes de un bloque de BLAKE2b.
const BLOQUE: usize = 128;
/// Bytes del resumen más grande.
pub const RESUMEN_MAXIMO: usize = 64;

const IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

/// Permutaciones del mensaje por ronda (RFC 7693, 2.7); la ronda `r` usa la
/// fila `r % 10`.
const SIGMA: [[u8; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

/// BLAKE2b incremental.
pub struct Blake2b {
    h: [u64; 8],
    bufer: [u8; BLOQUE],
    ocupado: usize,
    /// Bytes ya comprimidos (sin los del búfer).
    contador: u128,
    salida: usize,
}

#[inline(always)]
fn g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

impl Blake2b {
    /// Un resumen de `salida` bytes (1 a 64).
    pub fn nuevo(salida: usize) -> Blake2b {
        assert!((1..=RESUMEN_MAXIMO).contains(&salida), "BLAKE2b: el resumen va de 1 a 64 bytes");
        let mut h = IV;
        // Bloque de parámetros: largo del resumen, sin llave, fanout 1, profundidad 1.
        h[0] ^= 0x0101_0000 ^ salida as u64;
        Blake2b { h, bufer: [0; BLOQUE], ocupado: 0, contador: 0, salida }
    }

    fn comprimir(&mut self, bloque: &[u8; BLOQUE], ultimo: bool) {
        let mut m = [0u64; 16];
        for (i, palabra) in m.iter_mut().enumerate() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bloque[i * 8..i * 8 + 8]);
            *palabra = u64::from_le_bytes(b);
        }
        let mut v = [0u64; 16];
        v[..8].copy_from_slice(&self.h);
        v[8..].copy_from_slice(&IV);
        v[12] ^= self.contador as u64;
        v[13] ^= (self.contador >> 64) as u64;
        if ultimo {
            v[14] = !v[14];
        }
        for ronda in 0..12 {
            let s = &SIGMA[ronda % 10];
            g(&mut v, 0, 4, 8, 12, m[s[0] as usize], m[s[1] as usize]);
            g(&mut v, 1, 5, 9, 13, m[s[2] as usize], m[s[3] as usize]);
            g(&mut v, 2, 6, 10, 14, m[s[4] as usize], m[s[5] as usize]);
            g(&mut v, 3, 7, 11, 15, m[s[6] as usize], m[s[7] as usize]);
            g(&mut v, 0, 5, 10, 15, m[s[8] as usize], m[s[9] as usize]);
            g(&mut v, 1, 6, 11, 12, m[s[10] as usize], m[s[11] as usize]);
            g(&mut v, 2, 7, 8, 13, m[s[12] as usize], m[s[13] as usize]);
            g(&mut v, 3, 4, 9, 14, m[s[14] as usize], m[s[15] as usize]);
        }
        for i in 0..8 {
            self.h[i] ^= v[i] ^ v[i + 8];
        }
    }

    /// Agrega bytes. El último bloque se guarda hasta `terminar`: solo se
    /// comprime un bloque lleno cuando llega algo después de él.
    pub fn agregar(&mut self, mut datos: &[u8]) {
        while !datos.is_empty() {
            if self.ocupado == BLOQUE {
                self.contador += BLOQUE as u128;
                let bloque = self.bufer;
                self.comprimir(&bloque, false);
                self.ocupado = 0;
            }
            let cuantos = (BLOQUE - self.ocupado).min(datos.len());
            self.bufer[self.ocupado..self.ocupado + cuantos].copy_from_slice(&datos[..cuantos]);
            self.ocupado += cuantos;
            datos = &datos[cuantos..];
        }
    }

    /// Termina y devuelve el resumen (de los bytes que se pidieron).
    pub fn terminar(mut self) -> Vec<u8> {
        self.contador += self.ocupado as u128;
        for b in self.bufer[self.ocupado..].iter_mut() {
            *b = 0;
        }
        let bloque = self.bufer;
        self.comprimir(&bloque, true);
        let mut todo = [0u8; 64];
        for (i, palabra) in self.h.iter().enumerate() {
            todo[i * 8..i * 8 + 8].copy_from_slice(&palabra.to_le_bytes());
        }
        todo[..self.salida].to_vec()
    }
}

/// El resumen de `salida` bytes de la unión de las `partes`.
pub fn resumen(salida: usize, partes: &[&[u8]]) -> Vec<u8> {
    let mut b = Blake2b::nuevo(salida);
    for p in partes {
        b.agregar(p);
    }
    b.terminar()
}
