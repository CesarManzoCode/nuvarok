//! Una estructura del RM como bytes: se arma y se lee por desplazamientos, que
//! son los de la versión de firmware que acepta el módulo.
//!
//! Salirse es un error de este código y no del aparato: lo que contesta el GSP
//! se recibe ya con el largo comprobado.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Debug, Default)]
pub struct Datos(pub Vec<u8>);

impl Datos {
    pub fn nuevos(largo: usize) -> Datos {
        Datos(vec![0; largo])
    }

    pub fn largo(&self) -> usize {
        self.0.len()
    }

    #[track_caller]
    pub fn poner(&mut self, d: usize, bytes: &[u8]) {
        self.0[d..d + bytes.len()].copy_from_slice(bytes);
    }

    #[track_caller]
    pub fn p8(&mut self, d: usize, v: u8) {
        self.0[d] = v;
    }

    #[track_caller]
    pub fn p16(&mut self, d: usize, v: u16) {
        self.poner(d, &v.to_le_bytes());
    }

    #[track_caller]
    pub fn p32(&mut self, d: usize, v: u32) {
        self.poner(d, &v.to_le_bytes());
    }

    #[track_caller]
    pub fn p64(&mut self, d: usize, v: u64) {
        self.poner(d, &v.to_le_bytes());
    }

    /// Varios números de 32 bits con su lugar: `(desplazamiento, valor)`.
    #[track_caller]
    pub fn con(mut self, campos: &[(usize, u32)]) -> Datos {
        for (d, v) in campos {
            self.p32(*d, *v);
        }
        self
    }

    #[track_caller]
    pub fn n8(&self, d: usize) -> u8 {
        self.0[d]
    }

    #[track_caller]
    pub fn n16(&self, d: usize) -> u16 {
        u16::from_le_bytes([self.0[d], self.0[d + 1]])
    }

    #[track_caller]
    pub fn n32(&self, d: usize) -> u32 {
        u32::from_le_bytes([self.0[d], self.0[d + 1], self.0[d + 2], self.0[d + 3]])
    }

    #[track_caller]
    pub fn n64(&self, d: usize) -> u64 {
        u64::from(self.n32(d)) | u64::from(self.n32(d + 4)) << 32
    }

    /// Un texto con cero al final.
    #[track_caller]
    pub fn texto(&self, d: usize, largo: usize) -> String {
        let t = &self.0[d..d + largo];
        let fin = t.iter().position(|b| *b == 0).unwrap_or(largo);
        String::from_utf8_lossy(&t[..fin]).into_owned()
    }
}
