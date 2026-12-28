//! Leer con límites lo que entrega el aparato y armar lo que se le manda.

use alloc::vec::Vec;

use controlador::familias::wifi::Mac;

pub fn byte(d: &[u8], o: usize) -> Option<u8> {
    d.get(o).copied()
}

pub fn le16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o.checked_add(2)?)?.try_into().ok()?))
}

pub fn le32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

pub fn be16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(o..o.checked_add(2)?)?.try_into().ok()?))
}

pub fn be32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

pub fn mac_en(d: &[u8], o: usize) -> Option<Mac> {
    d.get(o..o.checked_add(6)?)?.try_into().ok()
}

/// Arma una orden byte a byte, sin estructuras que dependan del compilador.
#[derive(Default, Clone)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    pub fn nuevo() -> Escritor {
        Escritor(Vec::new())
    }

    pub fn u8(&mut self, v: u8) -> &mut Escritor {
        self.0.push(v);
        self
    }

    pub fn le16(&mut self, v: u16) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn le32(&mut self, v: u32) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Escritor {
        self.0.extend_from_slice(v);
        self
    }

    pub fn ceros(&mut self, n: usize) -> &mut Escritor {
        self.0.resize(self.0.len().saturating_add(n), 0);
        self
    }

    /// Exactamente `n` bytes: los de `v`, recortados o rellenos con ceros.
    pub fn fijo(&mut self, v: &[u8], n: usize) -> &mut Escritor {
        let copia = v.len().min(n);
        self.0.extend_from_slice(&v[..copia]);
        self.ceros(n - copia)
    }

    pub fn largo(&self) -> usize {
        self.0.len()
    }

    pub fn fijar_le16(&mut self, posicion: usize, v: u16) {
        if let Some(d) = self.0.get_mut(posicion..posicion.saturating_add(2)) {
            d.copy_from_slice(&v.to_le_bytes());
        }
    }

    /// `{etiqueta le16, largo le16}` y lo que escriba `f`; el largo incluye la
    /// cabecera (el formato de todo TLV del MCU).
    pub fn tlv(&mut self, etiqueta: u16, f: impl FnOnce(&mut Escritor)) -> &mut Escritor {
        let inicio = self.0.len();
        self.le16(etiqueta).le16(0);
        f(self);
        let largo = u16::try_from(self.0.len() - inicio).unwrap_or(u16::MAX);
        self.fijar_le16(inicio + 2, largo);
        self
    }

    pub fn fin(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.0)
    }
}
