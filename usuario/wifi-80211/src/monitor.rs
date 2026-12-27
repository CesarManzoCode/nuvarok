//! Lo recibido en modo monitor, con la cabecera radiotap delante, y lo que se
//! inyecta con una.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Intento, TASAS_LEGADAS, Tasa, Trama, recibida};

/// Bits de presencia.
const TSFT: u32 = 1 << 0;
const BANDERAS: u32 = 1 << 1;
const TASA: u32 = 1 << 2;
const CANAL: u32 = 1 << 3;
const SENAL: u32 = 1 << 5;
const RUIDO: u32 = 1 << 6;
const MCS: u32 = 1 << 19;
const AMPDU: u32 = 1 << 20;
const VHT: u32 = 1 << 21;
const HE: u32 = 1 << 23;

const FCS_MALO: u8 = 0x40;

/// La trama con su cabecera radiotap.
pub fn con_radiotap(t: &Trama) -> Vec<u8> {
    let mut hay = BANDERAS | CANAL;
    // Los campos van en el orden de sus bits, cada uno alineado a su medida.
    let mut c: Vec<u8> = Vec::with_capacity(t.datos.len() + 64);
    c.resize(8, 0);
    let alinear = |c: &mut Vec<u8>, a: usize| c.resize(c.len().next_multiple_of(a), 0);
    if t.tsf != 0 {
        hay |= TSFT;
        c.extend_from_slice(&t.tsf.to_le_bytes());
    }
    c.push(if t.marcas & recibida::FCS_MAL != 0 { FCS_MALO } else { 0 });
    if let Some(Tasa::Legado { x100k, .. }) = t.tasa {
        hay |= TASA;
        c.push((x100k / 5) as u8);
    }
    alinear(&mut c, 2);
    c.extend_from_slice(&t.mhz.to_le_bytes());
    let cck = matches!(t.tasa, Some(Tasa::Legado { x100k: 10 | 20 | 55 | 110, .. }));
    let banda = if Banda::de_mhz(t.mhz) == Some(Banda::G2) { 0x0080 } else { 0x0100 };
    c.extend_from_slice(&(banda | if cck { 0x0020u16 } else { 0x0040 }).to_le_bytes());
    if t.senal != 0 {
        hay |= SENAL;
        c.push(t.senal as u8);
    }
    if t.ruido != 0 {
        hay |= RUIDO;
        c.push(t.ruido as u8);
    }
    if let Some(Tasa::Ht { mcs, ancho, gi_corto }) = t.tasa {
        hay |= MCS;
        // Se sabe el ancho, el MCS y el intervalo.
        c.extend_from_slice(&[0x07, u8::from(ancho == Ancho::M40) | u8::from(gi_corto) << 2, mcs]);
    }
    if t.marcas & recibida::EN_AMPDU != 0 {
        hay |= AMPDU;
        alinear(&mut c, 4);
        c.extend_from_slice(&t.ampdu.to_le_bytes());
        c.extend_from_slice(&[0; 4]);
    }
    match t.tasa {
        Some(Tasa::Vht { mcs, flujos, ancho, gi_corto }) => {
            hay |= VHT;
            alinear(&mut c, 2);
            let ancho = match ancho.mhz() {
                20 => 0,
                40 => 1,
                80 => 4,
                _ => 11,
            };
            // Se saben el intervalo y el ancho.
            c.extend_from_slice(&0x0044u16.to_le_bytes());
            c.extend_from_slice(&[u8::from(gi_corto) << 2, ancho, mcs << 4 | flujos & 0xf, 0, 0, 0, 0, 0]);
            c.extend_from_slice(&[0, 0]);
        }
        Some(Tasa::He { mcs, flujos, ancho, gi, dcm }) => {
            hay |= HE;
            alinear(&mut c, 2);
            let ancho = match ancho.mhz() {
                20 => 0,
                40 => 1,
                80 => 2,
                _ => 3u16,
            };
            let datos: [u16; 6] = [
                // De un usuario; se saben MCS, DCM y ancho.
                0x0020 | 0x0040 | 0x4000,
                0x0002,
                u16::from(mcs & 0xf) << 8 | u16::from(dcm) << 12,
                0,
                ancho | u16::from(gi & 3) << 4,
                u16::from(flujos & 0xf),
            ];
            for d in datos {
                c.extend_from_slice(&d.to_le_bytes());
            }
        }
        _ => {}
    }
    let largo = c.len() as u16;
    c[2..4].copy_from_slice(&largo.to_le_bytes());
    c[4..8].copy_from_slice(&hay.to_le_bytes());
    c.extend_from_slice(&t.datos);
    c
}

/// Lo que pide quien inyecta: la trama y, si las dijo, la tasa y si quiere acuse.
pub struct Inyectada<'a> {
    pub trama: &'a [u8],
    pub tasa: Option<Intento>,
    pub sin_acuse: bool,
}

/// Lee una cabecera radiotap de envío. Un campo que no se conoce tras los que sí
/// termina la lectura; nada se inventa.
pub fn leer_radiotap(d: &[u8]) -> Option<Inyectada<'_>> {
    if *d.first()? != 0 {
        return None;
    }
    let largo = usize::from(crate::u16le(d, 2)?);
    let trama = d.get(largo..)?;
    let cabecera = d.get(..largo)?;
    let hay = crate::u32le(d, 4)?;
    let mut en = 8;
    let mut mas = hay;
    while mas & 1 << 31 != 0 {
        mas = crate::u32le(cabecera, en)?;
        en += 4;
    }
    let mut r = Inyectada { trama, tasa: None, sin_acuse: false };
    let intento = |tasa| Some(Intento { tasa, veces: 1, rts: false, cts: false });
    // Alineación y medida de cada campo hasta el 19.
    const CAMPOS: [(usize, usize); 20] = [
        (8, 8), (1, 1), (1, 1), (2, 4), (2, 2), (1, 1), (1, 1), (2, 2), (2, 2), (2, 2), (1, 1), (1, 1), (1, 1), (1, 1), (2, 2), (2, 2),
        (1, 1), (1, 1), (4, 8), (1, 3),
    ];
    for (bit, (alineacion, medida)) in CAMPOS.into_iter().enumerate() {
        if hay >> bit & 1 == 0 {
            continue;
        }
        en = en.next_multiple_of(alineacion);
        let v = cabecera.get(en..en + medida)?;
        en += medida;
        match bit {
            2 => {
                let x100k = u16::from(v[0]) * 5;
                if TASAS_LEGADAS.contains(&x100k) {
                    r.tasa = intento(Tasa::Legado { x100k, preambulo_corto: false });
                }
            }
            15 => r.sin_acuse = u16::from_le_bytes([v[0], v[1]]) & 0x0008 != 0,
            17 => {
                if let Some(t) = &mut r.tasa {
                    t.veces = v[0].saturating_add(1);
                }
            }
            19 if v[0] & 0x02 != 0 && v[2] < 32 => {
                let ancho = if v[1] & 3 == 1 { Ancho::M40 } else { Ancho::M20 };
                r.tasa = intento(Tasa::Ht { mcs: v[2], ancho, gi_corto: v[1] & 4 != 0 });
            }
            _ => {}
        }
    }
    Some(r)
}
