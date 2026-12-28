//! Lo que hay que saber de una trama 802.11 para pasársela al chip.

use alloc::vec::Vec;

pub const TIPO_GESTION: u8 = 0;
pub const TIPO_CONTROL: u8 = 1;
pub const TIPO_DATOS: u8 = 2;

const HACIA_EL_PUNTO: u8 = 0x01;
const DESDE_EL_PUNTO: u8 = 0x02;
const ORDENADA: u8 = 0x80;

pub fn tipo(d: &[u8]) -> u8 {
    d.first().map_or(0, |b| (b >> 2) & 3)
}

pub fn subtipo(d: &[u8]) -> u8 {
    d.first().map_or(0, |b| b >> 4)
}

/// Bytes de la cabecera, o `None` si la trama no llega a tenerla.
pub fn largo_cabecera(d: &[u8]) -> Option<usize> {
    let (&control, &banderas) = (d.first()?, d.get(1)?);
    let sub = control >> 4;
    let largo = match (control >> 2) & 3 {
        TIPO_DATOS => {
            let cuatro = banderas & (HACIA_EL_PUNTO | DESDE_EL_PUNTO) == HACIA_EL_PUNTO | DESDE_EL_PUNTO;
            let calidad = sub & 8 != 0;
            24 + if cuatro { 6 } else { 0 }
                + if calidad { 2 } else { 0 }
                + if calidad && banderas & ORDENADA != 0 { 4 } else { 0 }
        }
        TIPO_GESTION => 24 + if banderas & ORDENADA != 0 { 4 } else { 0 },
        // CTS y ACK.
        TIPO_CONTROL if sub == 12 || sub == 13 => 10,
        _ => 16,
    };
    (d.len() >= largo).then_some(largo)
}

/// Agrega a `destino` la trama con la cabecera rellenada a múltiplo de 4, que es
/// como la quiere el chip.
pub fn acolchar(d: &[u8], destino: &mut Vec<u8>) {
    match largo_cabecera(d) {
        Some(h) if h % 4 != 0 && d.len() > h => {
            destino.extend_from_slice(&d[..h]);
            destino.resize(destino.len() + (4 - h % 4), 0);
            destino.extend_from_slice(&d[h..]);
        }
        _ => destino.extend_from_slice(d),
    }
}

/// Quita el relleno que el chip pone tras la cabecera al recibir.
pub fn desacolchar(d: &mut Vec<u8>) {
    if let Some(h) = largo_cabecera(d)
        && h % 4 != 0
    {
        let relleno = 4 - h % 4;
        if d.len() >= h + relleno {
            d.drain(h..h + relleno);
        }
    }
}

/// Un `BlockAckReq` comprimido: pide al otro que avance su ventana hasta `desde`.
pub fn pedir_avance(destino: &[u8; 6], propia: &[u8; 6], tid: u8, desde: u16) -> [u8; 20] {
    let mut t = [0u8; 20];
    t[0] = 0x84;
    t[4..10].copy_from_slice(destino);
    t[10..16].copy_from_slice(propia);
    // Comprimido, con su TID.
    let control = 0x0004u16 | u16::from(tid & 15) << 12;
    t[16..18].copy_from_slice(&control.to_le_bytes());
    t[18..20].copy_from_slice(&((desde & 0xfff) << 4).to_le_bytes());
    t
}
