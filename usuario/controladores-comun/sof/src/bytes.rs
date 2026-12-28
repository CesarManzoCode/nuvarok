//! Lectura y escritura de estructuras little-endian, sin suponer alineación ni
//! que el archivo diga la verdad.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

/// Los bytes que quedan por leer.
#[derive(Clone, Copy)]
pub struct Lector<'a>(pub &'a [u8]);

impl<'a> Lector<'a> {
    pub fn largo(&self) -> usize {
        self.0.len()
    }

    pub fn vacio(&self) -> bool {
        self.0.is_empty()
    }

    pub fn tomar(&mut self, n: usize) -> Result<&'a [u8], Fallo> {
        if n > self.0.len() {
            return Err(Fallo::protocolo(format!("faltan datos: se piden {} bytes y quedan {}", n, self.0.len())));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    pub fn saltar(&mut self, n: usize) -> Result<(), Fallo> {
        self.tomar(n).map(|_| ())
    }

    pub fn u8(&mut self) -> Result<u8, Fallo> {
        Ok(self.tomar(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16, Fallo> {
        let b = self.tomar(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Result<u32, Fallo> {
        let b = self.tomar(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// El `u32` en `en`, o 0 si no está.
pub fn u32_en(b: &[u8], en: usize) -> u32 {
    match b.get(en..en.saturating_add(4)) {
        Some(x) => u32::from_le_bytes([x[0], x[1], x[2], x[3]]),
        None => 0,
    }
}

/// Un mensaje que se va armando.
#[derive(Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    pub fn nuevo() -> Escritor {
        Escritor(Vec::new())
    }

    pub fn u8(mut self, v: u8) -> Escritor {
        self.0.push(v);
        self
    }

    pub fn u16(mut self, v: u16) -> Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(mut self, v: u32) -> Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn ceros(mut self, n: usize) -> Escritor {
        self.0.resize(self.0.len() + n, 0);
        self
    }

    pub fn bytes(mut self, b: &[u8]) -> Escritor {
        self.0.extend_from_slice(b);
        self
    }

    pub fn fin(self) -> Vec<u8> {
        self.0
    }
}
