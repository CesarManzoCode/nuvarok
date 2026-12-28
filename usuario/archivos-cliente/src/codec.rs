//! Codificación explícita de los mensajes del servicio (little endian), sin
//! `unsafe` ni estructuras volcadas tal cual: cada campo se escribe y se lee
//! por su nombre y su ancho, y un mensaje truncado o con un largo que no cabe
//! es `FormatoInvalido`, nunca una lectura fuera del búfer.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;

/// Largo más grande que se acepta para un trozo de bytes con su largo
/// delante (rutas, nombres, textos): un mensaje entero cabe en 64 KiB.
pub const MAX_TROZO: usize = 64 * 1024;

/// Arma un mensaje.
#[derive(Debug, Default)]
pub struct Escritor {
    bytes: Vec<u8>,
}

impl Escritor {
    pub fn nuevo() -> Escritor {
        Escritor { bytes: Vec::new() }
    }

    pub fn con_capacidad(n: usize) -> Escritor {
        Escritor { bytes: Vec::with_capacity(n) }
    }

    pub fn u8(&mut self, v: u8) {
        self.bytes.push(v);
    }

    pub fn u16(&mut self, v: u16) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn booleano(&mut self, v: bool) {
        self.bytes.push(v as u8);
    }

    /// Bytes tal cual, sin largo.
    pub fn crudo(&mut self, datos: &[u8]) {
        self.bytes.extend_from_slice(datos);
    }

    /// Un trozo de bytes con su largo (u32) delante.
    pub fn trozo(&mut self, datos: &[u8]) {
        self.u32(datos.len() as u32);
        self.bytes.extend_from_slice(datos);
    }

    pub fn texto(&mut self, texto: &str) {
        self.trozo(texto.as_bytes());
    }

    pub fn largo(&self) -> usize {
        self.bytes.len()
    }

    pub fn en_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Lee un mensaje.
#[derive(Debug, Clone)]
pub struct Lector<'a> {
    datos: &'a [u8],
    pos: usize,
}

impl<'a> Lector<'a> {
    pub fn nuevo(datos: &'a [u8]) -> Lector<'a> {
        Lector { datos, pos: 0 }
    }

    /// Los bytes que faltan por leer.
    pub fn resto(&self) -> &'a [u8] {
        &self.datos[self.pos..]
    }

    pub fn quedan(&self) -> usize {
        self.datos.len() - self.pos
    }

    /// Toma `n` bytes crudos.
    pub fn tomar(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let fin = self.pos.checked_add(n).ok_or(Error::FormatoInvalido)?;
        let trozo = self.datos.get(self.pos..fin).ok_or(Error::FormatoInvalido)?;
        self.pos = fin;
        Ok(trozo)
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.tomar(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16, Error> {
        let b = self.tomar(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        let b = self.tomar(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32(&mut self) -> Result<i32, Error> {
        Ok(self.u32()? as i32)
    }

    pub fn u64(&mut self) -> Result<u64, Error> {
        let b = self.tomar(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    pub fn i64(&mut self) -> Result<i64, Error> {
        Ok(self.u64()? as i64)
    }

    pub fn booleano(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::FormatoInvalido),
        }
    }

    /// Un trozo de bytes con su largo (u32) delante.
    pub fn trozo(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u32()? as usize;
        if n > MAX_TROZO {
            return Err(Error::FormatoInvalido);
        }
        self.tomar(n)
    }

    /// Un texto UTF-8 con su largo delante.
    pub fn texto(&mut self) -> Result<&'a str, Error> {
        core::str::from_utf8(self.trozo()?).map_err(|_| Error::FormatoInvalido)
    }

    /// Un texto con su largo delante, copiado.
    pub fn cadena(&mut self) -> Result<String, Error> {
        Ok(String::from(self.texto()?))
    }
}
