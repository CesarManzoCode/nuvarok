//! Los TLV de WMI (ath10k-TLV, ath11k y ath12k): cabecera `len:u16, tag:u16`,
//! valores alineados a 4.

use alloc::vec::Vec;

use crate::le::{Armado, o16, o32};

pub const ARREGLO_U32: u16 = 0x10;
pub const ARREGLO_BYTES: u16 = 0x11;
pub const ARREGLO_ESTRUCTURAS: u16 = 0x12;
pub const ARREGLO_FIJAS: u16 = 0x13;

/// Una orden hecha de TLV.
#[derive(Default)]
pub struct Tlv(pub Armado);

impl Tlv {
    pub fn nuevo() -> Tlv {
        Tlv(Armado::nuevo())
    }

    /// Un TLV con lo que escriba `valor`; el largo se completa solo.
    pub fn con(&mut self, etiqueta: u16, valor: impl FnOnce(&mut Armado)) -> &mut Tlv {
        let desde = self.0.0.len();
        self.0.u32(0);
        valor(&mut self.0);
        self.0.alinear(4);
        let largo = (self.0.0.len() - desde - 4).min(usize::from(u16::MAX));
        let cabecera = u32::from(etiqueta) << 16 | largo as u32;
        if let Some(c) = self.0.0.get_mut(desde..desde + 4) {
            c.copy_from_slice(&cabecera.to_le_bytes());
        }
        self
    }

    pub fn bytes(&mut self, datos: &[u8]) -> &mut Tlv {
        self.con(ARREGLO_BYTES, |a| {
            a.bytes(datos);
        })
    }

    pub fn u32s(&mut self, datos: &[u32]) -> &mut Tlv {
        self.con(ARREGLO_U32, |a| {
            for &v in datos {
                a.u32(v);
            }
        })
    }

    pub fn terminar(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.0.0)
    }
}

/// Los TLV de un mensaje, uno tras otro; se corta en el primero mal formado.
pub fn recorrer(d: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut i = 0;
    core::iter::from_fn(move || {
        if i + 4 > d.len() {
            return None;
        }
        let largo = usize::from(o16(d, i));
        let etiqueta = o16(d, i + 2);
        let valor = d.get(i + 4..i + 4 + largo)?;
        i += 4 + largo.next_multiple_of(4);
        Some((etiqueta, valor))
    })
}

/// El primero con esa etiqueta.
pub fn buscar(d: &[u8], etiqueta: u16) -> Option<&[u8]> {
    recorrer(d).find(|t| t.0 == etiqueta).map(|t| t.1)
}

/// Las palabras de un valor, por índice (0 si no está).
pub fn palabra(v: &[u8], i: usize) -> u32 {
    o32(v, i * 4)
}
