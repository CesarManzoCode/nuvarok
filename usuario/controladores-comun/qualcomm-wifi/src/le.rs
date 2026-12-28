//! Lectura y escritura *little-endian* con los límites comprobados: todo lo que
//! sale del chip o de un archivo de firmware pasa por aquí.

use alloc::vec::Vec;

pub fn u8_en(d: &[u8], i: usize) -> Option<u8> {
    d.get(i).copied()
}

pub fn u16_en(d: &[u8], i: usize) -> Option<u16> {
    let b = d.get(i..i.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    let b = d.get(i..i.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn u64_en(d: &[u8], i: usize) -> Option<u64> {
    Some(u64::from(u32_en(d, i)?) | u64::from(u32_en(d, i.checked_add(4)?)?) << 32)
}

/// Como las anteriores, con 0 si no alcanza: para campos que un firmware viejo
/// no manda.
pub fn o16(d: &[u8], i: usize) -> u16 {
    u16_en(d, i).unwrap_or(0)
}

pub fn o32(d: &[u8], i: usize) -> u32 {
    u32_en(d, i).unwrap_or(0)
}

/// Escribe en `d` si cabe.
pub fn poner16(d: &mut [u8], i: usize, v: u16) {
    if let Some(b) = d.get_mut(i..i.saturating_add(2)) {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

pub fn poner32(d: &mut [u8], i: usize, v: u32) {
    if let Some(b) = d.get_mut(i..i.saturating_add(4)) {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

/// Un mensaje que se arma campo por campo.
#[derive(Clone, Default)]
pub struct Armado(pub Vec<u8>);

impl Armado {
    pub fn nuevo() -> Armado {
        Armado(Vec::new())
    }

    pub fn u8(&mut self, v: u8) -> &mut Armado {
        self.0.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Armado {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Armado {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Armado {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Armado {
        self.0.extend_from_slice(v);
        self
    }

    pub fn ceros(&mut self, n: usize) -> &mut Armado {
        let largo = self.0.len().saturating_add(n);
        self.0.resize(largo, 0);
        self
    }

    /// Rellena con ceros hasta un múltiplo de `a`.
    pub fn alinear(&mut self, a: usize) -> &mut Armado {
        let largo = self.0.len().next_multiple_of(a.max(1));
        self.0.resize(largo, 0);
        self
    }

    /// `n` bytes exactos de `v`, recortado o rellenado.
    pub fn fijo(&mut self, v: &[u8], n: usize) -> &mut Armado {
        let toma = v.len().min(n);
        self.0.extend_from_slice(&v[..toma]);
        self.ceros(n - toma)
    }

    /// Una dirección MAC en las dos palabras de `wmi_mac_addr`.
    pub fn mac(&mut self, m: &[u8; 6]) -> &mut Armado {
        self.bytes(m).ceros(2)
    }

    pub fn largo(&self) -> usize {
        self.0.len()
    }
}
