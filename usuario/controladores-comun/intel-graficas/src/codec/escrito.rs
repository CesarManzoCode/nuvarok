//! Escribir cabeceras bit a bit, como las piden H.264, HEVC, VP9 y AV1.

use alloc::vec::Vec;

/// Bits escritos de mayor a menor.
#[derive(Default)]
pub(crate) struct Escrito {
    bytes: Vec<u8>,
    bits: usize,
}

impl Escrito {
    pub fn de_bytes(b: &[u8]) -> Escrito {
        Escrito { bytes: b.to_vec(), bits: b.len() * 8 }
    }

    pub fn u(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            let resto = self.bits % 8;
            if resto == 0 {
                self.bytes.push(0);
            }
            if v >> i & 1 != 0
                && let Some(b) = self.bytes.last_mut()
            {
                *b |= 0x80 >> resto;
            }
            self.bits += 1;
        }
    }

    /// Exp-Golomb sin signo.
    pub fn ue(&mut self, v: u32) {
        let x = v.saturating_add(1);
        let n = x.ilog2();
        self.u(0, n);
        self.u(x, n + 1);
    }

    /// Exp-Golomb con signo.
    pub fn se(&mut self, v: i32) {
        let n = if v > 0 { 2 * v.unsigned_abs() - 1 } else { 2 * v.unsigned_abs() };
        self.ue(n);
    }

    /// `rbsp_trailing_bits`.
    pub fn cerrar(&mut self) {
        self.u(1, 1);
        self.alinear();
    }

    /// Ceros hasta el siguiente byte.
    pub fn alinear(&mut self) {
        while self.bits % 8 != 0 {
            self.u(0, 1);
        }
    }

    /// Añade otro escrito; este ha de acabar en un byte entero.
    pub fn seguir(&mut self, otro: &Escrito) {
        self.bytes.extend_from_slice(&otro.bytes);
        self.bits += otro.bits;
    }

    /// Los bytes escritos.
    pub fn largo(&self) -> usize {
        self.bytes.len()
    }

    /// Los bits escritos.
    pub fn cuantos(&self) -> usize {
        self.bits
    }

    /// Los bits que lleva la última palabra, de 1 a 32.
    pub fn sobran(&self) -> u32 {
        match self.bits % 32 {
            0 => 32,
            n => n as u32,
        }
    }

    /// En palabras, con los bytes en el orden del flujo.
    pub fn palabras(&self) -> Vec<u32> {
        self.bytes
            .chunks(4)
            .map(|c| {
                let mut b = [0u8; 4];
                b[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(b)
            })
            .collect()
    }
}
