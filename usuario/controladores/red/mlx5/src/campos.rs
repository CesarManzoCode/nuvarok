//! Los campos de las estructuras del firmware: enteros big-endian dentro de
//! palabras de 32 bits, con la posición contada en bits desde el comienzo y
//! desde el más alto de cada palabra, como las tablas del manual (PRM).

use alloc::vec::Vec;

/// Un campo: posición en bits y ancho (de 1 a 32, sin cruzar una palabra).
pub type Campo = (usize, u32);

fn mascara(ancho: u32) -> u32 {
    if ancho >= 32 { u32::MAX } else { (1 << ancho) - 1 }
}

pub fn be32(d: &[u8], en: usize) -> u32 {
    d.get(en..en.saturating_add(4)).and_then(|t| t.try_into().ok()).map_or(0, u32::from_be_bytes)
}

pub fn be16(d: &[u8], en: usize) -> u16 {
    d.get(en..en.saturating_add(2)).and_then(|t| t.try_into().ok()).map_or(0, u16::from_be_bytes)
}

pub fn be64(d: &[u8], en: usize) -> u64 {
    u64::from(be32(d, en)) << 32 | u64::from(be32(d, en.saturating_add(4)))
}

/// Pone el campo; fuera de `d` no hace nada.
pub fn poner(d: &mut [u8], (bit, ancho): Campo, valor: u32) {
    let en = bit / 32 * 4;
    let Some(corrimiento) = 32u32.checked_sub(ancho + (bit % 32) as u32) else { return };
    let actual = be32(d, en);
    let nuevo = actual & !(mascara(ancho) << corrimiento) | (valor & mascara(ancho)) << corrimiento;
    if let Some(t) = d.get_mut(en..en + 4) {
        t.copy_from_slice(&nuevo.to_be_bytes());
    }
}

pub fn leer(d: &[u8], (bit, ancho): Campo) -> u32 {
    let Some(corrimiento) = 32u32.checked_sub(ancho + (bit % 32) as u32) else { return 0 };
    be32(d, bit / 32 * 4) >> corrimiento & mascara(ancho)
}

/// Copia bytes a partir del byte `en`.
pub fn bytes(d: &mut [u8], en: usize, valor: &[u8]) {
    if let Some(t) = d.get_mut(en..en.saturating_add(valor.len())) {
        t.copy_from_slice(valor);
    }
}

/// La entrada de una orden: empieza por el código de operación.
pub struct Entrada(pub Vec<u8>);

impl Entrada {
    pub fn nueva(operacion: u16, largo: usize) -> Entrada {
        let mut d = alloc::vec![0u8; largo.max(16)];
        poner(&mut d, (0, 16), u32::from(operacion));
        Entrada(d)
    }

    /// `op_mod`, en la segunda palabra.
    pub fn modo(self, valor: u16) -> Entrada {
        self.campo((0x30, 16), u32::from(valor))
    }

    pub fn campo(mut self, campo: Campo, valor: u32) -> Entrada {
        poner(&mut self.0, campo, valor);
        self
    }

    pub fn largo64(mut self, en: usize, valor: u64) -> Entrada {
        bytes(&mut self.0, en, &valor.to_be_bytes());
        self
    }
}
