//! QMI: mensajes con cabecera de tipo, número y campos `tipo-largo-valor`.

use alloc::vec::Vec;

use crate::le::{o16, o32};

pub const PETICION: u8 = 0;
pub const RESPUESTA: u8 = 2;
pub const AVISO: u8 = 4;

/// Arma los campos de un mensaje.
#[derive(Default)]
pub struct Campos(pub Vec<u8>);

impl Campos {
    pub fn bytes(&mut self, tipo: u8, v: &[u8]) -> &mut Self {
        self.0.push(tipo);
        self.0.extend_from_slice(&(v.len() as u16).to_le_bytes());
        self.0.extend_from_slice(v);
        self
    }

    pub fn u8(&mut self, tipo: u8, v: u8) -> &mut Self {
        self.bytes(tipo, &[v])
    }

    pub fn u32(&mut self, tipo: u8, v: u32) -> &mut Self {
        self.bytes(tipo, &v.to_le_bytes())
    }

    pub fn u64(&mut self, tipo: u8, v: u64) -> &mut Self {
        self.bytes(tipo, &v.to_le_bytes())
    }

    pub fn mensaje(&self, numero: u16, id: u16) -> Vec<u8> {
        let mut m = Vec::with_capacity(7 + self.0.len());
        m.push(PETICION);
        m.extend_from_slice(&numero.to_le_bytes());
        m.extend_from_slice(&id.to_le_bytes());
        m.extend_from_slice(&(self.0.len() as u16).to_le_bytes());
        m.extend_from_slice(&self.0);
        m
    }
}

pub struct Mensaje<'a> {
    pub clase: u8,
    pub numero: u16,
    pub id: u16,
    cuerpo: &'a [u8],
}

pub fn leer(d: &[u8]) -> Option<Mensaje<'_>> {
    if d.len() < 7 {
        return None;
    }
    let largo = usize::from(o16(d, 5));
    Some(Mensaje { clase: d[0], numero: o16(d, 1), id: o16(d, 3), cuerpo: d.get(7..7 + largo)? })
}

impl<'a> Mensaje<'a> {
    pub fn campo(&self, tipo: u8) -> Option<&'a [u8]> {
        let mut d = self.cuerpo;
        while d.len() >= 3 {
            let largo = usize::from(o16(d, 1));
            let v = d.get(3..3 + largo)?;
            if d[0] == tipo {
                return Some(v);
            }
            d = &d[3 + largo..];
        }
        None
    }

    pub fn u32(&self, tipo: u8) -> Option<u32> {
        self.campo(tipo).filter(|v| v.len() >= 4).map(|v| o32(v, 0))
    }

    /// El resultado de una respuesta: `(resultado, error)`.
    pub fn resultado(&self) -> Option<(u16, u16)> {
        self.campo(0x02).filter(|v| v.len() >= 4).map(|v| (o16(v, 0), o16(v, 2)))
    }
}
