//! Las huellas guardadas en la llave (authenticatorBioEnrollment): qué lector
//! tiene, apuntar un dedo muestra a muestra, listar, nombrar y borrar.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::cbor::Valor;
use crate::ctap2::{mapa, pedir};
use crate::pin::Permiso;
use crate::{LlaveFido, PLAZO_MS, PLAZO_TOQUE_MS, estado_de};

const HUELLAS: u8 = 0x09;
/// La de las llaves 2.1 previas.
const HUELLAS_PREVIA: u8 = 0x40;
/// La única modalidad que define CTAP.
const DEDO: u8 = 0x01;

const EMPEZAR: u8 = 0x01;
const SEGUIR: u8 = 0x02;
const CANCELAR: u8 = 0x03;
const LISTAR: u8 = 0x04;
const RENOMBRAR: u8 = 0x05;
const BORRAR: u8 = 0x06;
const SENSOR: u8 = 0x07;

const ORDEN_DESCONOCIDA: u8 = 0x01;
/// Lo que contesta al listar cuando no hay ninguna.
const OPCION_INVALIDA: u8 = 0x2c;

/// Cuántas muestras como mucho se aceptan antes de dar la llave por rota.
pub const MUESTRAS_MAXIMAS: u32 = 64;

/// Cómo salió una muestra.
pub fn nombre_muestra(estado: u8) -> &'static str {
    match estado {
        0x00 => "buena",
        0x01 => "el dedo quedó muy arriba",
        0x02 => "el dedo quedó muy abajo",
        0x03 => "el dedo quedó muy a la izquierda",
        0x04 => "el dedo quedó muy a la derecha",
        0x05 => "demasiado rápido",
        0x06 => "demasiado lento",
        0x07 => "mala calidad",
        0x08 => "el dedo quedó muy torcido",
        0x09 => "demasiado corta",
        0x0a => "no se pudo juntar con las otras",
        0x0b => "ese dedo ya está apuntado",
        0x0d => "nadie tocó el lector",
        0x0e => "falta levantar el dedo",
        _ => "muestra rechazada",
    }
}

fn orden(llave: &dyn LlaveFido, m: &Valor, plazo_ms: u32) -> Result<Valor, Fallo> {
    match pedir(llave, HUELLAS, Some(m), plazo_ms) {
        Err(f) if estado_de(&f) == Some(ORDEN_DESCONOCIDA) => pedir(llave, HUELLAS_PREVIA, Some(m), plazo_ms),
        r => r,
    }
}

/// Una suborden con permiso: se autoriza la modalidad, la suborden y sus
/// parámetros.
fn sub(llave: &dyn LlaveFido, p: &Permiso, suborden: u8, parametros: Option<Valor>, plazo_ms: u32) -> Result<Valor, Fallo> {
    let mut firmado = alloc::vec![DEDO, suborden];
    if let Some(v) = &parametros {
        firmado.extend_from_slice(&v.codificar());
    }
    let m = mapa(alloc::vec![
        (1, Some(Valor::Entero(i64::from(DEDO)))),
        (2, Some(Valor::Entero(i64::from(suborden)))),
        (3, parametros),
        (4, Some(Valor::Entero(p.protocolo()))),
        (5, Some(Valor::Bytes(p.autorizar(&firmado)))),
    ]);
    orden(llave, &m, plazo_ms)
}

/// Las que no piden permiso.
fn libre(llave: &dyn LlaveFido, suborden: u8) -> Result<Valor, Fallo> {
    let m = mapa(alloc::vec![(1, Some(Valor::Entero(i64::from(DEDO)))), (2, Some(Valor::Entero(i64::from(suborden))))]);
    orden(llave, &m, PLAZO_MS)
}

fn numero(v: &Valor, k: i64) -> u32 {
    v.clave(k).and_then(Valor::entero).and_then(|n| u32::try_from(n).ok()).unwrap_or(0)
}

pub struct Sensor {
    /// Si el dedo se desliza en vez de apoyarse.
    pub deslizar: bool,
    /// Muestras buenas que hacen falta, como mucho.
    pub muestras: u32,
    pub nombre_maximo: u32,
}

pub fn sensor(llave: &dyn LlaveFido) -> Result<Sensor, Fallo> {
    let r = libre(llave, SENSOR)?;
    Ok(Sensor { deslizar: numero(&r, 2) == 2, muestras: numero(&r, 3), nombre_maximo: numero(&r, 8) })
}

pub struct Avance {
    /// La huella que se está apuntando.
    pub id: Vec<u8>,
    /// Cómo salió la última muestra (`nombre_muestra`).
    pub estado: u8,
    /// Muestras buenas que faltan; cero es apuntada.
    pub faltan: u32,
}

fn avance(r: &Valor, id: &[u8]) -> Result<Avance, Fallo> {
    let id = r.clave(4).and_then(Valor::como_bytes).unwrap_or(id);
    if id.is_empty() {
        return Err(Fallo::protocolo("la llave no dijo qué huella está apuntando"));
    }
    let faltan = r.clave(6).and_then(Valor::entero).and_then(|n| u32::try_from(n).ok());
    let faltan = faltan.ok_or_else(|| Fallo::protocolo("la llave no dijo cuántas muestras faltan"))?;
    Ok(Avance { id: id.to_vec(), estado: numero(r, 5) as u8, faltan })
}

/// Pide la primera muestra de un dedo nuevo (permiso `para::HUELLAS`).
pub fn empezar(llave: &dyn LlaveFido, p: &Permiso) -> Result<Avance, Fallo> {
    let r = sub(llave, p, EMPEZAR, None, PLAZO_TOQUE_MS)?;
    avance(&r, &[])
}

/// Otra muestra del mismo dedo.
pub fn seguir(llave: &dyn LlaveFido, p: &Permiso, id: &[u8]) -> Result<Avance, Fallo> {
    let r = sub(llave, p, SEGUIR, Some(mapa(alloc::vec![(1, Some(Valor::bytes(id)))])), PLAZO_TOQUE_MS)?;
    avance(&r, id)
}

/// Abandona lo que se estuviera apuntando.
pub fn cancelar(llave: &dyn LlaveFido) -> Result<(), Fallo> {
    libre(llave, CANCELAR).map(|_| ())
}

pub struct Huella {
    pub id: Vec<u8>,
    pub nombre: String,
}

pub fn listar(llave: &dyn LlaveFido, p: &Permiso) -> Result<Vec<Huella>, Fallo> {
    let r = match sub(llave, p, LISTAR, None, PLAZO_MS) {
        Err(f) if estado_de(&f) == Some(OPCION_INVALIDA) => return Ok(Vec::new()),
        r => r?,
    };
    let lista = r.clave(7).and_then(Valor::lista).unwrap_or_default();
    Ok(lista
        .iter()
        .filter_map(|h| {
            Some(Huella {
                id: h.clave(1)?.como_bytes()?.to_vec(),
                nombre: String::from(h.clave(2).and_then(Valor::como_texto).unwrap_or_default()),
            })
        })
        .collect())
}

pub fn renombrar(llave: &dyn LlaveFido, p: &Permiso, id: &[u8], nombre: &str) -> Result<(), Fallo> {
    let parametros = mapa(alloc::vec![(1, Some(Valor::bytes(id))), (2, Some(Valor::texto(nombre)))]);
    sub(llave, p, RENOMBRAR, Some(parametros), PLAZO_MS).map(|_| ())
}

pub fn borrar(llave: &dyn LlaveFido, p: &Permiso, id: &[u8]) -> Result<(), Fallo> {
    sub(llave, p, BORRAR, Some(mapa(alloc::vec![(1, Some(Valor::bytes(id)))])), PLAZO_MS).map(|_| ())
}
