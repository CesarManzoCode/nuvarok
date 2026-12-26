//! El aparato según sus descriptores: las entidades de la interfaz AudioControl
//! y las alternativas de sus AudioStreaming, en las versiones 1.0, 2.0 y 3.0.
//! Los desplazamientos son los de las tablas de cada especificación (I-113);
//! un descriptor corto no da nada.

use alloc::vec::Vec;

use controlador::buses::usb::{Interfaz, Velocidad};
use usb_midi::descriptores::{Alterna, PuntoCrudo};

use crate::formato::{Codificacion, Muestra};

pub const CLASE_AUDIO: u8 = 0x01;
pub const CONTROL: u8 = 0x01;
pub const STREAMING: u8 = 0x02;
const CS_INTERFAZ: u8 = 0x24;
const CS_PUNTO: u8 = 0x25;

/// `wTerminalType` de un terminal que lleva el audio por USB (Terminal Types, 2.1).
pub const TERMINAL_USB: u16 = 0x0101;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V1,
    V2,
    V3,
    V4,
}

/// `bInterfaceProtocol` de la interfaz AudioControl.
pub fn version(protocolo: u8) -> Version {
    match protocolo {
        0x20 => Version::V2,
        0x30 => Version::V3,
        0x40 => Version::V4,
        _ => Version::V1,
    }
}

pub enum Clase {
    TerminalEntrada { tipo: u16, reloj: u16, canales: u8, cluster: u16, controles: u32 },
    TerminalSalida { tipo: u16, fuente: u16, reloj: u16, controles: u32 },
    Mezclador { fuentes: Vec<u16>, salidas: u8, controles: Vec<u8> },
    Selector { fuentes: Vec<u16> },
    /// Unidad de funciones: los mandos del canal maestro y de cada canal. En
    /// 1.0 un bit por mando; desde 2.0, dos (1: se lee; 3: se escribe).
    Funciones { fuente: u16, mandos: Vec<u32> },
    /// Efectos, procesos, extensiones y conversores de frecuencia: se pasa a
    /// través.
    Paso { fuentes: Vec<u16> },
    RelojFuente { atributos: u8, controles: u32 },
    RelojSelector { fuentes: Vec<u16> },
    RelojMultiplicador { fuente: u16 },
}

pub struct Entidad {
    pub id: u16,
    pub clase: Clase,
}

impl Entidad {
    /// Las entidades de audio de las que recibe.
    pub fn fuentes(&self) -> &[u16] {
        match &self.clase {
            Clase::TerminalSalida { fuente, .. } | Clase::Funciones { fuente, .. } => core::slice::from_ref(fuente),
            Clase::Mezclador { fuentes, .. } | Clase::Selector { fuentes } | Clase::Paso { fuentes } => fuentes,
            _ => &[],
        }
    }
}

/// Un dominio de alimentación (3.0) y lo que tarda en volver de D1.
pub struct Dominio {
    pub id: u16,
    pub recuperacion_us: u32,
}

#[derive(Default)]
pub struct Control {
    pub entidades: Vec<Entidad>,
    pub dominios: Vec<Dominio>,
    /// Las interfaces de streaming que nombra la cabecera de 1.0.
    pub interfaces: Vec<u8>,
    /// Los conectores de cada terminal (4.0): terminal y conector con sensor.
    pub conectores: Vec<(u16, u16)>,
}

impl Control {
    pub fn entidad(&self, id: u16) -> Option<&Entidad> {
        self.entidades.iter().find(|e| e.id == id)
    }
}

fn de16(d: &[u8], en: usize) -> u16 {
    d.get(en..en + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

/// Un número de entidad de 8 bits.
fn de16b(d: &[u8], en: usize) -> u16 {
    u16::from(de8(d, en))
}

fn de32(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn de8(d: &[u8], en: usize) -> u8 {
    d.get(en).copied().unwrap_or(0)
}

/// `bNrInPins` en `en` y las fuentes que lo siguen.
fn pines(d: &[u8], en: usize) -> Vec<u16> {
    let n = usize::from(de8(d, en));
    d.get(en + 1..en + 1 + n).map(|b| b.iter().map(|&x| u16::from(x)).collect()).unwrap_or_default()
}

/// Los mandos de una unidad de funciones: `ancho` bytes por canal desde `desde`.
fn mandos(d: &[u8], desde: usize, ancho: usize, fin: usize) -> Vec<u32> {
    let Some(tabla) = d.get(desde..d.len().saturating_sub(fin)) else { return Vec::new() };
    tabla
        .chunks_exact(ancho.max(1))
        .map(|c| c.iter().take(4).enumerate().fold(0, |a, (k, &b)| a | u32::from(b) << (8 * k)))
        .collect()
}

fn entidad_1(d: &[u8]) -> Option<Entidad> {
    let id = u16::from(de8(d, 3));
    let clase = match (de8(d, 2), d.len()) {
        (0x02, 12..) => Clase::TerminalEntrada { tipo: de16(d, 4), reloj: 0, canales: de8(d, 7), cluster: 0, controles: 0 },
        (0x03, 9..) => Clase::TerminalSalida { tipo: de16(d, 4), fuente: de16b(d, 7), reloj: 0, controles: 0 },
        (0x04, 6..) => {
            let p = usize::from(de8(d, 4));
            let salidas = de8(d, 5 + p);
            // Tras `bNrChannels`, la disposición (2) y el índice de nombres.
            let controles = d.get(9 + p..d.len().saturating_sub(1)).map(Vec::from).unwrap_or_default();
            Clase::Mezclador { fuentes: pines(d, 4), salidas, controles }
        }
        (0x05, 6..) => Clase::Selector { fuentes: pines(d, 4) },
        (0x06, 7..) => Clase::Funciones { fuente: de16b(d, 4), mandos: mandos(d, 6, usize::from(de8(d, 5)), 1) },
        (0x07 | 0x08, 8..) => Clase::Paso { fuentes: pines(d, 6) },
        _ => return None,
    };
    Some(Entidad { id, clase })
}

fn entidad_2(d: &[u8]) -> Option<Entidad> {
    let id = u16::from(de8(d, 3));
    let clase = match (de8(d, 2), d.len()) {
        (0x02, 17..) => Clase::TerminalEntrada {
            tipo: de16(d, 4),
            reloj: de16b(d, 7),
            canales: de8(d, 8),
            cluster: 0,
            controles: u32::from(de16(d, 14)),
        },
        (0x03, 12..) => Clase::TerminalSalida { tipo: de16(d, 4), fuente: de16b(d, 7), reloj: de16b(d, 8), controles: u32::from(de16(d, 9)) },
        (0x04, 13..) => {
            let p = usize::from(de8(d, 4));
            let salidas = de8(d, 5 + p);
            let controles = d.get(11 + p..d.len().saturating_sub(2)).map(Vec::from).unwrap_or_default();
            Clase::Mezclador { fuentes: pines(d, 4), salidas, controles }
        }
        (0x05, 7..) => Clase::Selector { fuentes: pines(d, 4) },
        (0x06, 10..) => Clase::Funciones { fuente: de16b(d, 4), mandos: mandos(d, 5, 4, 1) },
        (0x07, 8..) => Clase::Paso { fuentes: Vec::from([de16b(d, 6)]) },
        (0x08 | 0x09, 8..) => Clase::Paso { fuentes: pines(d, 6) },
        (0x0a, 8..) => Clase::RelojFuente { atributos: de8(d, 4), controles: u32::from(de8(d, 5)) },
        (0x0b, 7..) => Clase::RelojSelector { fuentes: pines(d, 4) },
        (0x0c, 7..) => Clase::RelojMultiplicador { fuente: de16b(d, 4) },
        (0x0d, 8..) => Clase::Paso { fuentes: Vec::from([de16b(d, 4)]) },
        _ => return None,
    };
    Some(Entidad { id, clase })
}

fn entidad_3(d: &[u8]) -> Option<Entidad> {
    let id = u16::from(de8(d, 3));
    let clase = match (de8(d, 2), d.len()) {
        (0x02, 20..) => Clase::TerminalEntrada {
            tipo: de16(d, 4),
            reloj: de16b(d, 7),
            canales: 0,
            cluster: de16(d, 12),
            controles: de32(d, 8),
        },
        (0x03, 19..) => Clase::TerminalSalida { tipo: de16(d, 4), fuente: de16b(d, 7), reloj: de16b(d, 8), controles: de32(d, 9) },
        // De los mezcladores de 3.0 solo se usa por dónde pasa el audio.
        (0x05, 8..) => Clase::Paso { fuentes: pines(d, 4) },
        (0x06, 8..) => Clase::Selector { fuentes: pines(d, 4) },
        (0x07, 11..) => Clase::Funciones { fuente: de16b(d, 4), mandos: mandos(d, 5, 4, 2) },
        (0x08, 8..) => Clase::Paso { fuentes: Vec::from([de16b(d, 6)]) },
        (0x09 | 0x0a, 8..) => Clase::Paso { fuentes: pines(d, 6) },
        (0x0b, 12..) => Clase::RelojFuente { atributos: de8(d, 4), controles: de32(d, 5) },
        (0x0c, 7..) => Clase::RelojSelector { fuentes: pines(d, 4) },
        (0x0d, 7..) => Clase::RelojMultiplicador { fuente: de16b(d, 4) },
        (0x0e, 8..) => Clase::Paso { fuentes: Vec::from([de16b(d, 4)]) },
        _ => return None,
    };
    Some(Entidad { id, clase })
}

/// Lee la interfaz AudioControl.
pub fn leer_control(v: Version, a: &Alterna) -> Control {
    let mut c = Control::default();
    for d in a.extra.iter().filter(|d| d.len() >= 4 && d[1] == CS_INTERFAZ) {
        if d[2] == 0x01 {
            if v == Version::V1 {
                c.interfaces = pines(d, 7).iter().map(|&n| n as u8).collect();
            }
            continue;
        }
        if v == Version::V3 && d[2] == 0x10 {
            let p = usize::from(de8(d, 8));
            if d.len() >= 9 + p {
                // En pasos de 50 µs.
                c.dominios.push(Dominio { id: u16::from(d[3]), recuperacion_us: u32::from(de16(d, 4)) * 50 });
            }
            continue;
        }
        let e = match v {
            Version::V1 => entidad_1(d),
            Version::V2 => entidad_2(d),
            Version::V3 => entidad_3(d),
            Version::V4 => None,
        };
        c.entidades.extend(e);
    }
    c
}

// --- Las alternativas de AudioStreaming -------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frecuencias {
    Lista(Vec<u32>),
    Rango(u32, u32),
    /// Las dice el reloj (2.0 y 3.0).
    DelReloj,
}

/// Cómo se sincroniza un punto de datos (`bmAttributes`, bits 2 y 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sincronia {
    Ninguna,
    Asincrona,
    Adaptativa,
    Sincrona,
}

#[derive(Clone, Copy, Debug)]
pub struct Punto {
    pub direccion: u8,
    pub sincronia: Sincronia,
    /// Es de datos que además marcan el ritmo de la reproducción.
    pub implicito: bool,
    /// Bytes que caben en un intervalo de servicio.
    pub max: usize,
    /// Intervalos de servicio por segundo.
    pub por_segundo: u32,
}

#[derive(Clone, Debug)]
pub struct Alt {
    pub interfaz: u8,
    pub alternativa: u8,
    pub terminal: u16,
    pub muestra: Muestra,
    pub canales: u8,
    /// Para los canales de 3.0, que se piden aparte.
    pub cluster: u16,
    pub frecuencias: Frecuencias,
    /// Tramos en los que la alternativa vale (4.0); vacío: en todos.
    pub validas: Vec<(u32, u32)>,
    pub datos: Punto,
    pub retro: Option<Punto>,
    /// El punto admite que se le fije la frecuencia (1.0).
    pub fija_frecuencia: bool,
}

impl Alt {
    pub fn cuadro(&self) -> usize {
        self.muestra.hueco * usize::from(self.canales)
    }
}

/// Intervalos de servicio por segundo de un punto periódico.
fn por_segundo(velocidad: Velocidad, intervalo: u8) -> u32 {
    let base: u32 = if velocidad >= Velocidad::Alta { 8000 } else { 1000 };
    (base >> u32::from(intervalo.clamp(1, 16) - 1)).max(1)
}

fn punto(velocidad: Velocidad, i: Option<&Interfaz>, p: &PuntoCrudo) -> Punto {
    let suyo = i.and_then(|i| i.puntos.iter().find(|x| x.direccion == p.direccion));
    Punto {
        direccion: p.direccion,
        sincronia: match p.atributos >> 2 & 3 {
            1 => Sincronia::Asincrona,
            2 => Sincronia::Adaptativa,
            3 => Sincronia::Sincrona,
            _ => Sincronia::Ninguna,
        },
        implicito: p.atributos >> 4 & 3 == 2,
        max: suyo.map_or(usize::from(p.paquete & 0x7ff), |x| x.bytes_por_intervalo()),
        por_segundo: por_segundo(velocidad, p.intervalo),
    }
}

/// El punto de datos (y el de retroalimentación) de una alternativa isócrona.
pub fn puntos(velocidad: Velocidad, i: Option<&Interfaz>, a: &Alterna) -> Option<(Punto, Option<Punto>)> {
    let isocronos = || a.puntos.iter().filter(|p| p.atributos & 3 == 1);
    // El de datos: uso "datos" o "retroalimentación implícita", y no el que otro
    // nombra como su punto de sincronía.
    let datos = isocronos().find(|p| p.atributos >> 4 & 3 != 1 && !isocronos().any(|q| q.sincronia == p.direccion))?;
    let entra = datos.direccion & 0x80 != 0;
    let retro = isocronos().find(|p| {
        p.direccion != datos.direccion
            && (p.direccion & 0x80 != 0) != entra
            && (p.atributos >> 4 & 3 == 1 || p.direccion == datos.sincronia)
    });
    Some((punto(velocidad, i, datos), retro.map(|p| punto(velocidad, i, p))))
}

/// Las frecuencias de un descriptor de formato de 1.0 (tablas 2-2 y 2-3).
fn frecuencias_1(d: &[u8]) -> Frecuencias {
    let de24 = |k: usize| d.get(8 + 3 * k..11 + 3 * k).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]));
    match de8(d, 7) {
        0 => Frecuencias::Rango(de24(0).unwrap_or(0), de24(1).unwrap_or(0)),
        n => Frecuencias::Lista((0..usize::from(n)).filter_map(de24).collect()),
    }
}

/// Lee una alternativa de streaming que lleve audio; `None` si no se entiende.
pub fn leer_alt(v: Version, velocidad: Velocidad, interfaces: &[Interfaz], a: &Alterna) -> Option<Alt> {
    let i = interfaces.iter().find(|i| i.numero == a.interfaz && i.alternativa == a.alternativa);
    let (datos, retro) = puntos(velocidad, i, a)?;
    let cs = |subtipo: u8| a.extra.iter().find(|d| d.len() >= 4 && d[1] == CS_INTERFAZ && d[2] == subtipo);
    let general = cs(0x01)?;
    let terminal = u16::from(general[3]);
    let de_punto = a
        .puntos
        .iter()
        .find(|p| p.direccion == datos.direccion)
        .and_then(|p| p.extra.iter().find(|d| d.len() >= 4 && d[1] == CS_PUNTO && d[2] == 0x01));
    let pcm = |hueco: u8, bits: u8, codificacion| {
        let hueco = usize::from(hueco);
        let bits = u32::from(bits);
        let vale = (1..=4).contains(&hueco) && (codificacion != Codificacion::Flotante || hueco == 4);
        vale.then_some(Muestra { codificacion, hueco, bits: if bits == 0 { hueco as u32 * 8 } else { bits } })
    };
    let (muestra, canales, cluster, frecuencias) = match v {
        Version::V1 => {
            let etiqueta = de16(general, 5);
            let f = cs(0x02)?;
            if f.len() < 8 {
                return None;
            }
            // Los de tipo III (IEC 61937) usan la misma forma que el tipo I.
            let codificacion = match etiqueta {
                0x0001 => Codificacion::Pcm,
                0x0002 => Codificacion::Pcm8,
                0x0003 => Codificacion::Flotante,
                0x2001..=0x2006 => Codificacion::Comprimido,
                _ => return None,
            };
            (pcm(f[5], f[6], codificacion)?, f[4], 0, frecuencias_1(f))
        }
        Version::V2 => {
            if general.len() < 16 {
                return None;
            }
            let formatos = de32(general, 6);
            let canales = general[10];
            let muestra = match general[5] {
                1 => {
                    let f = cs(0x02).filter(|f| f.len() >= 6)?;
                    let codificacion = match formatos {
                        f if f & 0x1 != 0 => Codificacion::Pcm,
                        f if f & 0x2 != 0 => Codificacion::Pcm8,
                        f if f & 0x4 != 0 => Codificacion::Flotante,
                        _ => return None,
                    };
                    pcm(f[4], f[5], codificacion)?
                }
                // Tipo III: IEC 61937 en palabras de 16 bits.
                3 => pcm(2, 16, Codificacion::Comprimido)?,
                _ => return None,
            };
            (muestra, canales, 0, Frecuencias::DelReloj)
        }
        // Las de 4.0 las lee `v4`.
        Version::V4 => return None,
        Version::V3 => {
            if general.len() < 23 {
                return None;
            }
            let formatos = de32(general, 10);
            let codificacion = match formatos {
                f if f & 0x1 != 0 => Codificacion::Pcm,
                f if f & 0x2 != 0 => Codificacion::Pcm8,
                f if f & 0x4 != 0 => Codificacion::Flotante,
                // Del bit 8 en adelante, los comprimidos por IEC 61937.
                f if f >= 0x100 => Codificacion::Comprimido,
                _ => return None,
            };
            (pcm(general[18], general[19], codificacion)?, 0, de16(general, 8), Frecuencias::DelReloj)
        }
    };
    let fija_frecuencia = v == Version::V1 && de_punto.is_some_and(|d| d[3] & 0x01 != 0);
    Some(Alt {
        interfaz: a.interfaz,
        alternativa: a.alternativa,
        terminal,
        muestra,
        canales,
        cluster,
        frecuencias,
        validas: Vec::new(),
        datos,
        retro,
        fija_frecuencia,
    })
}
