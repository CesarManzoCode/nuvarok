//! Leer y armar las estructuras del firmware, todas en little-endian y sin
//! huecos. Lo que se lee viene del aparato: fuera de los límites vale 0.

use alloc::vec::Vec;

pub fn en8(d: &[u8], en: usize) -> u8 {
    d.get(en).copied().unwrap_or(0)
}

pub fn en16(d: &[u8], en: usize) -> u16 {
    u16::from(en8(d, en)) | u16::from(en8(d, en.saturating_add(1))) << 8
}

pub fn en32(d: &[u8], en: usize) -> u32 {
    u32::from(en16(d, en)) | u32::from(en16(d, en.saturating_add(2))) << 16
}

pub fn en64(d: &[u8], en: usize) -> u64 {
    u64::from(en32(d, en)) | u64::from(en32(d, en.saturating_add(4))) << 32
}

/// `largo` bytes desde `en`, o los que haya.
pub fn rebanada(d: &[u8], en: usize, largo: usize) -> &[u8] {
    let desde = en.min(d.len());
    let hasta = desde.saturating_add(largo).min(d.len());
    &d[desde..hasta]
}

/// Una orden que se va armando campo por campo.
#[derive(Clone, Default)]
pub struct Arma(pub Vec<u8>);

impl Arma {
    pub fn nueva() -> Arma {
        Arma(Vec::with_capacity(64))
    }

    pub fn largo(&self) -> usize {
        self.0.len()
    }

    pub fn b(&mut self, v: u8) -> &mut Arma {
        self.0.push(v);
        self
    }

    pub fn h(&mut self, v: u16) -> &mut Arma {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn w(&mut self, v: u32) -> &mut Arma {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn d(&mut self, v: u64) -> &mut Arma {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Arma {
        self.0.extend_from_slice(v);
        self
    }

    pub fn ceros(&mut self, n: usize) -> &mut Arma {
        self.0.resize(self.0.len().saturating_add(n), 0);
        self
    }

    /// `v` en un campo de `largo` bytes: recortado o con ceros.
    pub fn campo(&mut self, v: &[u8], largo: usize) -> &mut Arma {
        let n = v.len().min(largo);
        self.bytes(&v[..n]).ceros(largo - n)
    }

    /// Completa con ceros hasta medir `total`.
    pub fn hasta(&mut self, total: usize) -> &mut Arma {
        if self.0.len() < total {
            self.0.resize(total, 0);
        }
        self
    }

    /// Cambia bytes ya puestos; lo que se salga se ignora.
    pub fn pon(&mut self, en: usize, v: &[u8]) -> &mut Arma {
        for (n, b) in v.iter().enumerate() {
            if let Some(c) = self.0.get_mut(en.saturating_add(n)) {
                *c = *b;
            }
        }
        self
    }
}
