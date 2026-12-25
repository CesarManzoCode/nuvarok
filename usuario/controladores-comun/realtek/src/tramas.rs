//! Cuentas sobre tramas que también usa el módulo del 8139.

use alloc::vec::Vec;

use controlador::familias::red::SumaEnvio;

/// CRC-32 de Ethernet con el bit alto por delante, para el filtro de grupos.
pub fn crc_ethernet(datos: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &b in datos {
        for i in 0..8 {
            let sale = (crc >> 31) ^ u32::from((b >> i) & 1);
            crc <<= 1;
            if sale != 0 {
                crc ^= 0x04c1_1db7;
            }
        }
    }
    crc
}

pub(crate) fn doblar(mut s: u32) -> u16 {
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    s as u16
}

pub(crate) fn sumar(mut s: u32, datos: &[u8]) -> u32 {
    for par in datos.chunks(2) {
        s += u32::from(u16::from_be_bytes([par[0], par.get(1).copied().unwrap_or(0)]));
        s = (s & 0xffff) + (s >> 16);
    }
    s
}

/// La suma hecha por el procesador; `None` si las posiciones no caben.
pub fn sumar_aqui(datos: &[u8], s: &SumaEnvio) -> Option<Vec<u8>> {
    let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
    if lugar < desde {
        return None;
    }
    let mut suma = !doblar(sumar(0, datos.get(desde..)?));
    if suma == 0 && s.protocolo == 17 {
        suma = u16::MAX;
    }
    let mut c = datos.to_vec();
    c.get_mut(lugar..lugar.checked_add(2)?)?.copy_from_slice(&suma.to_be_bytes());
    Some(c)
}
