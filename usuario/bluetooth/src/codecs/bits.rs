//! Lectura y escritura de campos de bits, el más significativo primero.

use alloc::vec::Vec;

pub struct LectorBits<'a> {
    datos: &'a [u8],
    pos: usize,
}

impl<'a> LectorBits<'a> {
    pub fn nuevo(datos: &'a [u8]) -> LectorBits<'a> {
        LectorBits { datos, pos: 0 }
    }

    /// `n` bits (hasta 32), o `None` si no quedan.
    pub fn leer(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.datos.get(self.pos / 8)?;
            v = v << 1 | u32::from(byte >> (7 - self.pos % 8) & 1);
            self.pos += 1;
        }
        Some(v)
    }
}

#[derive(Default)]
pub struct EscritorBits {
    pub datos: Vec<u8>,
    ocupados: u32,
}

impl EscritorBits {
    /// Los `n` bits bajos de `v`.
    pub fn poner(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            if self.ocupados % 8 == 0 {
                self.datos.push(0);
            }
            if let Some(b) = self.datos.last_mut() {
                *b |= ((v >> i & 1) as u8) << (7 - self.ocupados % 8);
            }
            self.ocupados += 1;
        }
    }
}
