//! Cuerpo de los mensajes: enteros en little endian y trozos con su largo delante.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;

/// Arma un cuerpo.
#[derive(Clone, Debug, Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.u32(v as u32)
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn trozo(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }

    pub fn texto(&mut self, v: &str) -> &mut Self {
        self.trozo(v.as_bytes())
    }

    pub fn textos<S: AsRef<str>>(&mut self, v: &[S]) -> &mut Self {
        self.u32(v.len() as u32);
        for t in v {
            self.texto(t.as_ref());
        }
        self
    }
}

/// Lee un cuerpo; lo que no alcanza es `FormatoInvalido`.
#[derive(Clone, Debug)]
pub struct Lector<'a>(pub &'a [u8]);

impl<'a> Lector<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Error::FormatoInvalido)?;
        self.0 = b;
        Ok(a)
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        let mut b = [0u8; 4];
        b.copy_from_slice(self.tomar(4)?);
        Ok(u32::from_le_bytes(b))
    }

    pub fn i32(&mut self) -> Result<i32, Error> {
        self.u32().map(|v| v as i32)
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
        let n = self.u32()? as usize;
        // Cada texto ocupa al menos su largo: una cuenta mayor es mentira.
        if n > self.0.len() / 4 {
            return Err(Error::FormatoInvalido);
        }
        (0..n).map(|_| self.texto()).collect()
    }
}
