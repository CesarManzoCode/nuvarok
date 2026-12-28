//! Cuerpo de las peticiones y respuestas propias: enteros en little endian y
//! trozos de bytes con su largo delante.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;

/// Arma un cuerpo.
#[derive(Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    /// Con `capacidad` reservada: un cuerpo que lleva claves no debe crecer
    /// (cada crecimiento dejaría una copia sin borrar).
    pub fn con_capacidad(capacidad: usize) -> Escritor {
        Escritor(Vec::with_capacity(capacidad))
    }

    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn trozo(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }

    pub fn texto(&mut self, v: &str) {
        self.trozo(v.as_bytes());
    }

    pub fn textos(&mut self, v: &[String]) {
        self.u32(v.len() as u32);
        for t in v {
            self.texto(t);
        }
    }

    pub fn lista(&mut self, v: &[u32]) {
        self.u32(v.len() as u32);
        for &x in v {
            self.u32(x);
        }
    }
}

/// Lee un cuerpo; todo lo que no alcanza es `FormatoInvalido`.
pub struct Lector<'a>(pub &'a [u8]);

impl<'a> Lector<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.0.len() {
            return Err(Error::FormatoInvalido);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        let mut b = [0u8; 4];
        b.copy_from_slice(self.tomar(4)?);
        Ok(u32::from_le_bytes(b))
    }

    pub fn u64(&mut self) -> Result<u64, Error> {
        let mut b = [0u8; 8];
        b.copy_from_slice(self.tomar(8)?);
        Ok(u64::from_le_bytes(b))
    }

    pub fn trozo(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u32()? as usize;
        self.tomar(n)
    }

    pub fn texto(&mut self) -> Result<String, Error> {
        core::str::from_utf8(self.trozo()?).map(String::from).map_err(|_| Error::FormatoInvalido)
    }

    pub fn textos(&mut self) -> Result<Vec<String>, Error> {
        let n = self.u32()?;
        (0..n).map(|_| self.texto()).collect()
    }

    pub fn lista(&mut self) -> Result<Vec<u32>, Error> {
        let n = self.u32()? as usize;
        if n > self.0.len() / 4 {
            return Err(Error::FormatoInvalido);
        }
        (0..n).map(|_| self.u32()).collect()
    }
}
