//! Los datos de anuncio de LE y de la respuesta ampliada de BR/EDR: tramos de
//! largo, clase y valor (Core Specification Supplement, parte A).

use alloc::string::String;
use alloc::vec::Vec;

use crate::datos::{Lector, Uuid};

const BANDERAS: u8 = 0x01;
const UUID16_PARTE: u8 = 0x02;
const UUID16: u8 = 0x03;
const UUID32_PARTE: u8 = 0x04;
const UUID32: u8 = 0x05;
const UUID128_PARTE: u8 = 0x06;
const UUID128: u8 = 0x07;
const NOMBRE_CORTO: u8 = 0x08;
const NOMBRE: u8 = 0x09;
const APARIENCIA: u8 = 0x19;
const FABRICANTE: u8 = 0xff;

/// Lo que se entiende de un anuncio.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Datos {
    pub banderas: Option<u8>,
    pub nombre: Option<String>,
    pub apariencia: Option<u16>,
    pub servicios: Vec<Uuid>,
    /// Identificador de compañía y sus bytes.
    pub fabricante: Option<(u16, Vec<u8>)>,
}

pub fn leer(datos: &[u8]) -> Datos {
    let mut r = Datos::default();
    let mut l = Lector::nuevo(datos);
    while let Some(largo) = l.u8() {
        if largo == 0 {
            break;
        }
        let Some(tramo) = l.bytes(usize::from(largo)) else { break };
        let Some((&clase, v)) = tramo.split_first() else { break };
        match clase {
            BANDERAS => r.banderas = v.first().copied(),
            UUID16_PARTE | UUID16 => r.servicios.extend(v.chunks_exact(2).filter_map(Uuid::de_att)),
            UUID32_PARTE | UUID32 => r.servicios.extend(v.chunks_exact(4).filter_map(Uuid::de_att)),
            UUID128_PARTE | UUID128 => r.servicios.extend(v.chunks_exact(16).filter_map(Uuid::de_att)),
            NOMBRE_CORTO | NOMBRE if clase == NOMBRE || r.nombre.is_none() => {
                let fin = v.iter().position(|&b| b == 0).unwrap_or(v.len());
                r.nombre = v.get(..fin).map(|n| String::from_utf8_lossy(n).into_owned());
            }
            APARIENCIA => r.apariencia = v.try_into().ok().map(u16::from_le_bytes),
            FABRICANTE => {
                if let Some((id, resto)) = v.split_first_chunk::<2>() {
                    r.fabricante = Some((u16::from_le_bytes(*id), resto.to_vec()));
                }
            }
            _ => {}
        }
    }
    r
}

/// Agrega un tramo si cabe en `tope`.
fn poner(salida: &mut Vec<u8>, tope: usize, clase: u8, valor: &[u8]) -> bool {
    if salida.len() + 2 + valor.len() > tope || valor.len() > 254 {
        return false;
    }
    salida.push(valor.len() as u8 + 1);
    salida.push(clase);
    salida.extend_from_slice(valor);
    true
}

/// El nombre, entero o cortado para que quepa.
fn poner_nombre(salida: &mut Vec<u8>, tope: usize, nombre: &str) {
    let libre = tope.saturating_sub(salida.len() + 2).min(254);
    if nombre.len() <= libre {
        poner(salida, tope, NOMBRE, nombre.as_bytes());
    } else if libre > 0 {
        let mut n = libre;
        while !nombre.is_char_boundary(n) {
            n -= 1;
        }
        poner(salida, tope, NOMBRE_CORTO, &nombre.as_bytes()[..n]);
    }
}

/// Arma un anuncio de hasta `tope` bytes.
pub fn armar(tope: usize, banderas: Option<u8>, nombre: &str, apariencia: u16, servicios: &[Uuid]) -> Vec<u8> {
    let mut s = Vec::new();
    if let Some(b) = banderas {
        poner(&mut s, tope, BANDERAS, &[b]);
    }
    if apariencia != 0 {
        poner(&mut s, tope, APARIENCIA, &apariencia.to_le_bytes());
    }
    let cortos: Vec<u8> = servicios.iter().filter_map(|u| u.corto()).flat_map(u16::to_le_bytes).collect();
    if !cortos.is_empty() {
        poner(&mut s, tope, UUID16, &cortos);
    }
    poner_nombre(&mut s, tope, nombre);
    s
}
