//! La señalización de AVDTP 1.3 (PSM 0x0019): armar y desarmar los mensajes y
//! las capacidades de SBC.

use alloc::vec::Vec;

use crate::codecs::sbc::{Modo, Parametros};

pub mod senal {
    pub const DESCUBRIR: u8 = 0x01;
    pub const CAPACIDADES: u8 = 0x02;
    pub const CONFIGURAR: u8 = 0x03;
    pub const CONFIGURACION: u8 = 0x04;
    pub const RECONFIGURAR: u8 = 0x05;
    pub const ABRIR: u8 = 0x06;
    pub const EMPEZAR: u8 = 0x07;
    pub const CERRAR: u8 = 0x08;
    pub const SUSPENDER: u8 = 0x09;
    pub const ABORTAR: u8 = 0x0a;
    pub const TODAS_LAS_CAPACIDADES: u8 = 0x0c;
    pub const RETARDO: u8 = 0x0d;
}

pub mod tipo {
    pub const ORDEN: u8 = 0;
    pub const RECHAZO_GENERAL: u8 = 1;
    pub const ACEPTADA: u8 = 2;
    pub const RECHAZADA: u8 = 3;
}

pub mod error {
    pub const SEID_MALO: u8 = 0x12;
    pub const EN_USO: u8 = 0x13;
    pub const SIN_USAR: u8 = 0x14;
    pub const FORMATO: u8 = 0x18;
    pub const NO_SOPORTADO: u8 = 0x29;
    pub const ESTADO: u8 = 0x31;
}

/// Categorías de capacidad.
const TRANSPORTE: u8 = 0x01;
const CODEC: u8 = 0x07;
const RETARDO: u8 = 0x08;
/// Tipo de medio audio y códec SBC.
const AUDIO: u8 = 0x00;
const SBC: u8 = 0x00;

#[derive(Debug)]
pub struct Mensaje {
    pub etiqueta: u8,
    pub tipo: u8,
    pub senal: u8,
    pub cuerpo: Vec<u8>,
}

impl Mensaje {
    /// En un solo paquete (los mensajes propios son cortos).
    pub fn bytes(etiqueta: u8, tipo: u8, senal: u8, cuerpo: &[u8]) -> Vec<u8> {
        let mut v = Vec::from([etiqueta << 4 | tipo, senal]);
        v.extend_from_slice(cuerpo);
        v
    }
}

/// Junta los mensajes que llegan partidos.
#[derive(Default)]
pub struct Armador {
    parcial: Option<(Mensaje, u8)>,
}

impl Armador {
    pub fn recibir(&mut self, datos: &[u8]) -> Option<Mensaje> {
        let (&cabeza, resto) = datos.split_first()?;
        let (etiqueta, paquete, tipo) = (cabeza >> 4, cabeza >> 2 & 3, cabeza & 3);
        match paquete {
            0 => {
                let (&s, cuerpo) = resto.split_first()?;
                Some(Mensaje { etiqueta, tipo, senal: s & 0x3f, cuerpo: cuerpo.to_vec() })
            }
            1 => {
                let [paquetes, s, cuerpo @ ..] = resto else { return None };
                let m = Mensaje { etiqueta, tipo, senal: s & 0x3f, cuerpo: cuerpo.to_vec() };
                self.parcial = Some((m, paquetes.saturating_sub(1)));
                None
            }
            _ => {
                let (m, faltan) = self.parcial.as_mut()?;
                if m.etiqueta != etiqueta || m.cuerpo.len() + resto.len() > 4096 {
                    self.parcial = None;
                    return None;
                }
                m.cuerpo.extend_from_slice(resto);
                *faltan = faltan.saturating_sub(1);
                if paquete == 3 { self.parcial.take().map(|(m, _)| m) } else { None }
            }
        }
    }
}

/// Las categorías de un grupo de capacidades: `(categoría, contenido)`.
fn categorias(mut datos: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let [c, n, resto @ ..] = datos else { return None };
        let cuerpo = resto.get(..usize::from(*n))?;
        datos = &resto[cuerpo.len()..];
        Some((*c, cuerpo))
    })
}

/// Lo que ofrece un extremo de SBC.
#[derive(Clone, Copy, Debug)]
pub struct Capacidades {
    pub sbc: [u8; 4],
    pub retardo: bool,
}

/// `None` si el extremo no habla SBC.
pub fn capacidades(datos: &[u8]) -> Option<Capacidades> {
    let sbc = categorias(datos).find_map(|(c, v)| match (c, v) {
        (CODEC, [medio, SBC, a, b, min, max]) if medio >> 4 == AUDIO => Some([*a, *b, *min, *max]),
        _ => None,
    })?;
    Some(Capacidades { sbc, retardo: categorias(datos).any(|(c, _)| c == RETARDO) })
}

/// Las categorías de transporte, códec SBC y, si se pide, informe de retardo.
pub fn grupo(sbc: [u8; 4], retardo: bool) -> Vec<u8> {
    let mut v = Vec::from([TRANSPORTE, 0, CODEC, 6, AUDIO << 4, SBC]);
    v.extend_from_slice(&sbc);
    if retardo {
        v.extend_from_slice(&[RETARDO, 0]);
    }
    v
}

/// Todo lo que este lado decodifica y codifica de SBC.
pub const PROPIAS: [u8; 4] = [0xff, 0xff, 2, 250];

/// Elige una configuración de las capacidades del otro extremo: 48 kHz o 44,1,
/// estéreo conjunto, 16 bloques, 8 subbandas, por sonoridad y la calidad alta
/// de A2DP (tabla 4.7).
pub fn elegir(c: [u8; 4]) -> Option<[u8; 4]> {
    let primero = |v: u8, opciones: &[u8]| opciones.iter().copied().find(|o| v & o != 0);
    let frecuencia = primero(c[0], &[0x10, 0x20, 0x40, 0x80])?;
    let modo = primero(c[0], &[0x01, 0x02, 0x04, 0x08])?;
    let bloques = primero(c[1], &[0x10, 0x20, 0x40, 0x80])?;
    let subbandas = primero(c[1], &[0x04, 0x08])?;
    let asignacion = primero(c[1], &[0x01, 0x02])?;
    let alto: u8 = match (modo == 0x08, frecuencia == 0x10) {
        (true, true) => 29,
        (true, false) => 31,
        (false, true) => 51,
        (false, false) => 53,
    };
    let maximo = alto.min(c[3]).max(c[2]);
    Some([frecuencia | modo, bloques | subbandas | asignacion, c[2].max(2).min(maximo), maximo])
}

/// Los parámetros de una configuración (un solo bit por campo).
pub fn parametros(c: [u8; 4]) -> Option<Parametros> {
    let uno = |v: u8| v.count_ones() == 1;
    if !(uno(c[0] & 0xf0) && uno(c[0] & 0x0f) && uno(c[1] & 0xf0) && uno(c[1] & 0x0c) && uno(c[1] & 0x03)) {
        return None;
    }
    let frecuencia = match c[0] & 0xf0 {
        0x80 => 16000,
        0x40 => 32000,
        0x20 => 44100,
        _ => 48000,
    };
    let modo = match c[0] & 0x0f {
        0x08 => Modo::Mono,
        0x04 => Modo::Dual,
        0x02 => Modo::Estereo,
        _ => Modo::Conjunto,
    };
    let bloques = match c[1] & 0xf0 {
        0x80 => 4,
        0x40 => 8,
        0x20 => 12,
        _ => 16,
    };
    Some(Parametros {
        frecuencia,
        bloques,
        modo,
        snr: c[1] & 0x02 != 0,
        subbandas: if c[1] & 0x08 != 0 { 4 } else { 8 },
        bitpool: c[3],
        msbc: false,
    })
}
