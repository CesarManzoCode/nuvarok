//! La extensión CTA-861: modos por código, audio, altavoces, los bloques de
//! HDMI y HDMI Forum, colorimetría, HDR y YCbCr 4:2:0.

use super::{Edid, BLOQUE};
use crate::tiempos;
use alloc::format;
use alloc::vec::Vec;

const OUI_HDMI: u32 = 0x00_0c03;
const OUI_HDMI_FORUM: u32 = 0xc4_5dd8;
const OUI_AMD: u32 = 0x00_001a;

const BLOQUE_AUDIO: u8 = 1;
const BLOQUE_VIDEO: u8 = 2;
const BLOQUE_FABRICANTE: u8 = 3;
const BLOQUE_ALTAVOCES: u8 = 4;
const BLOQUE_EXTENDIDO: u8 = 7;

const EXT_CAPACIDAD_VIDEO: u8 = 0x00;
const EXT_COLORIMETRIA: u8 = 0x05;
const EXT_HDR: u8 = 0x06;
const EXT_VIDEO_420: u8 = 0x0e;
const EXT_MAPA_420: u8 = 0x0f;
const EXT_TIEMPO_DISPLAYID: u8 = 0x22;
const EXT_CUENTA_BLOQUES: u8 = 0x78;
const EXT_SCDB: u8 = 0x79;

/// El bloque de HDMI 1.4.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hdmi {
    pub direccion_fisica: u16,
    pub tmds_maximo_khz: u32,
    pub color_10_bits: bool,
    pub color_12_bits: bool,
    pub color_16_bits: bool,
    pub color_profundo_444: bool,
    /// Retraso de video y de audio tal como viene.
    pub retraso: Option<(u8, u8)>,
}

/// El bloque de HDMI Forum (2.0 y 2.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HdmiForum {
    /// 0 si no pasa de lo que dice el bloque de HDMI 1.4.
    pub tmds_maximo_khz: u32,
    /// Acepta el canal SCDC.
    pub scdc: bool,
    /// Admite aleatorizado también por debajo de 340 MHz.
    pub aleatorizado_bajo_340: bool,
    /// Velocidad de enlace FRL más alta (0: sin FRL).
    pub frl: u8,
    /// Entre qué frecuencias, en Hz, puede variar (VRR); el máximo 0 es sin tope propio.
    pub vrr: Option<(u8, u16)>,
}

/// Bits de colorimetría admitida, como los dos bytes de su bloque.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Colorimetria(pub u8, pub u8);

/// Metadatos estáticos de HDR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hdr {
    /// Curvas: 1 SDR, 2 gamma HDR, 4 PQ (ST 2084), 8 HLG.
    pub curvas: u8,
    pub tipos_metadatos: u8,
    /// Luminancias codificadas como en el EDID (0: sin dato).
    pub maxima: u8,
    pub media: u8,
    pub minima: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Cta {
    pub revision: u8,
    pub audio_basico: bool,
    pub ycbcr_444: bool,
    pub ycbcr_422: bool,
    /// Los VIC declarados, en orden.
    pub vics: Vec<u8>,
    pub audio: Vec<[u8; 3]>,
    pub altavoces: u8,
    pub hdmi: Option<Hdmi>,
    pub hdmi_forum: Option<HdmiForum>,
    pub colorimetria: Option<Colorimetria>,
    pub hdr: Option<Hdr>,
    /// Las frecuencias entre las que se mueve por HDMI (bloque de AMD), en Hz.
    pub freesync: Option<(u8, u8)>,
    pub capacidad_video: Option<u8>,
    /// Qué VIC de la lista admiten además 4:2:0 (vacío: todos).
    pub mapa_420: Option<Vec<u8>>,
}

/// La cuenta de extensiones que corrige HDMI Forum (HF-EEODB), si viene en el
/// primer bloque de la primera extensión.
pub(super) fn cuenta_corregida(bloque: &[u8]) -> Option<usize> {
    if bloque.len() < 7 || bloque[0] != 0x02 || bloque[1] < 3 {
        return None;
    }
    (bloque[4] >> 5 == BLOQUE_EXTENDIDO && bloque[4] & 31 >= 2 && bloque[5] == EXT_CUENTA_BLOQUES).then_some(usize::from(bloque[6]))
}

pub(super) fn leer(e: &mut Edid, b: &[u8]) {
    if b.len() < 4 {
        e.anotar(format!("CTA: extensión de {} bytes", b.len()));
        return;
    }
    let revision = b[1];
    e.cta.revision = revision;
    if revision >= 2 {
        e.cta.audio_basico |= b[3] & 0x40 != 0;
        e.cta.ycbcr_444 |= b[3] & 0x20 != 0;
        e.cta.ycbcr_422 |= b[3] & 0x10 != 0;
    }
    // Sin desplazamiento no hay ni bloques de datos ni tiempos detallados.
    let detalles = usize::from(b[2]);
    if detalles == 0 {
        return;
    }
    if !(4..BLOQUE).contains(&detalles) {
        e.anotar(format!("CTA: los tiempos detallados dicen empezar en {}", detalles));
        return;
    }
    if revision >= 3 {
        bloques_de_datos(e, &b[4..detalles.min(b.len())]);
    }
    // El último byte del bloque es la suma.
    let fin = b.len().min(BLOQUE - 1);
    for d in b.get(detalles..fin).unwrap_or(&[]).chunks_exact(18) {
        if d[0] == 0 && d[1] == 0 {
            break;
        }
        if let Some(m) = e.detallado(d) {
            e.agregar(m, "tiempo detallado de CTA");
        }
    }
}

/// La serie de bloques de datos (la de la extensión, o la que va en DisplayID).
pub(super) fn bloques_de_datos(e: &mut Edid, mut resto: &[u8]) {
    while let Some((&cabecera, cola)) = resto.split_first() {
        let largo = usize::from(cabecera & 31);
        let etiqueta = cabecera >> 5;
        if largo > cola.len() {
            e.anotar(format!("CTA: el bloque de etiqueta {} declara {} bytes y quedan {}", etiqueta, largo, cola.len()));
        }
        let datos = &cola[..largo.min(cola.len())];
        resto = &cola[datos.len()..];
        match etiqueta {
            BLOQUE_AUDIO => {
                for d in datos.chunks_exact(3) {
                    e.cta.audio.push([d[0], d[1], d[2]]);
                }
            }
            BLOQUE_VIDEO => {
                for &s in datos {
                    if let Some(vic) = vic_de(s) {
                        e.cta.vics.push(vic);
                        match tiempos::cea(vic) {
                            Some(mut m) => {
                                m.preferido = false;
                                e.agregar(m, "código VIC");
                            }
                            None => e.anotar(format!("CTA: VIC {} desconocido", vic)),
                        }
                    }
                }
            }
            BLOQUE_FABRICANTE if datos.len() >= 3 => {
                let oui = u32::from_le_bytes([datos[0], datos[1], datos[2], 0]);
                match oui {
                    OUI_HDMI => hdmi(e, &datos[3..]),
                    OUI_HDMI_FORUM => foro(e, &datos[3..]),
                    // La versión en dos bytes, la mínima y la máxima.
                    OUI_AMD => {
                        if let Some(&[minima, maxima]) = datos.get(5..7) {
                            e.cta.freesync = (minima > 0 && maxima > minima).then_some((minima, maxima));
                        }
                    }
                    _ => {}
                }
            }
            BLOQUE_ALTAVOCES => {
                if let Some(&a) = datos.first() {
                    e.cta.altavoces = a;
                }
            }
            BLOQUE_EXTENDIDO => {
                if let Some((&clase, cuerpo)) = datos.split_first() {
                    extendido(e, clase, cuerpo);
                }
            }
            _ => {}
        }
    }
}

/// El VIC de un descriptor corto de video.
fn vic_de(s: u8) -> Option<u8> {
    match s {
        0 | 128 | 254 | 255 => None,
        // Del 129 al 192 es el modo nativo del 1 al 64.
        129..=192 => Some(s - 128),
        _ => Some(s),
    }
}

fn hdmi(e: &mut Edid, d: &[u8]) {
    let dato = |i: usize| d.get(i).copied().unwrap_or(0);
    let mut h = Hdmi {
        direccion_fisica: u16::from_be_bytes([dato(0), dato(1)]),
        tmds_maximo_khz: u32::from(dato(3)) * 5000,
        color_10_bits: dato(2) & 0x10 != 0,
        color_12_bits: dato(2) & 0x20 != 0,
        color_16_bits: dato(2) & 0x40 != 0,
        color_profundo_444: dato(2) & 0x08 != 0,
        retraso: None,
    };
    let banderas = dato(4);
    let mut i = 5;
    if banderas & 0x80 != 0 {
        h.retraso = d.get(i..i + 2).map(|r| (r[0], r[1]));
        i += 2;
    }
    if banderas & 0x40 != 0 {
        i += 2;
    }
    // Los modos 4K propios de HDMI 1.4.
    if banderas & 0x20 != 0 {
        let cuantos = usize::from(dato(i + 1) >> 5);
        for n in 0..cuantos {
            let vic = match dato(i + 2 + n) {
                1 => 95,
                2 => 94,
                3 => 93,
                4 => 98,
                _ => continue,
            };
            if let Some(m) = tiempos::cea(vic) {
                e.agregar(m, "VIC de HDMI");
            }
        }
    }
    e.cta.hdmi = Some(h);
}

/// El cuerpo del bloque de HDMI Forum desde su byte de versión.
fn foro(e: &mut Edid, d: &[u8]) {
    let dato = |i: usize| d.get(i).copied().unwrap_or(0);
    e.cta.hdmi_forum = Some(HdmiForum {
        tmds_maximo_khz: u32::from(dato(1)) * 5000,
        scdc: dato(2) & 0x80 != 0,
        aleatorizado_bajo_340: dato(2) & 0x08 != 0,
        frl: dato(3) >> 4,
        vrr: Some((dato(5) & 0x3f, u16::from(dato(5) >> 6) << 8 | u16::from(dato(6)))).filter(|v| v.0 > 0),
    });
}

fn extendido(e: &mut Edid, clase: u8, d: &[u8]) {
    let dato = |i: usize| d.get(i).copied().unwrap_or(0);
    match clase {
        EXT_CAPACIDAD_VIDEO => e.cta.capacidad_video = d.first().copied(),
        EXT_COLORIMETRIA => e.cta.colorimetria = Some(Colorimetria(dato(0), dato(1))),
        EXT_HDR => {
            e.cta.hdr = Some(Hdr { curvas: dato(0), tipos_metadatos: dato(1), maxima: dato(2), media: dato(3), minima: dato(4) });
        }
        EXT_VIDEO_420 => {
            for &s in d {
                if let Some(m) = vic_de(s).and_then(tiempos::cea) {
                    if !e.modos_420.contains(&m) {
                        e.modos_420.push(m);
                    }
                }
            }
        }
        EXT_MAPA_420 => e.cta.mapa_420 = Some(d.to_vec()),
        // Un byte de revisión y un tiempo de DisplayID de tipo VII.
        EXT_TIEMPO_DISPLAYID => match d.get(1..21) {
            Some(t) => super::displayid::tiempo_detallado(e, t, 1),
            None => e.anotar(format!("CTA: tiempo de tipo VII de {} bytes", d.len())),
        },
        // Dos bytes reservados y lo mismo que el bloque de HDMI Forum.
        EXT_SCDB => foro(e, d.get(2..).unwrap_or(&[])),
        _ => {}
    }
}
