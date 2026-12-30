//! Los archivos de letras (TrueType, OpenType y colecciones `.ttc`): su índice de
//! tablas y lo que dice de qué letra es cada una. Se lee solo lo que se pide.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use rasterizar::fuentes::variacion;

use crate::Lector;

/// Lo más que mide una tabla que se carga.
const MAX_TABLA: usize = 64 << 20;

pub(crate) fn u16_en(d: &[u8], i: usize) -> Option<u16> {
    d.get(i..i.checked_add(2)?).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn i16_en(d: &[u8], i: usize) -> Option<i16> {
    u16_en(d, i).map(|v| v as i16)
}

pub(crate) fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i.checked_add(4)?).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Un archivo abierto: por tramos si el lector sabe, entero si no.
pub(crate) struct Archivo<'a> {
    lector: &'a dyn Lector,
    ruta: &'a str,
    entero: RefCell<Option<Vec<u8>>>,
}

impl<'a> Archivo<'a> {
    pub fn nuevo(lector: &'a dyn Lector, ruta: &'a str) -> Archivo<'a> {
        Archivo { lector, ruta, entero: RefCell::new(None) }
    }

    /// Hasta `largo` bytes desde `desde`.
    pub fn leer(&self, desde: usize, largo: usize) -> Option<Vec<u8>> {
        if largo > MAX_TABLA {
            return None;
        }
        if self.entero.borrow().is_none() {
            if let Some(t) = self.lector.tramo(self.ruta, desde as u64, largo) {
                return Some(t);
            }
            *self.entero.borrow_mut() = Some(self.lector.leer(self.ruta)?);
        }
        let e = self.entero.borrow();
        let d = e.as_ref()?;
        Some(d.get(desde.min(d.len())..desde.saturating_add(largo).min(d.len()))?.to_vec())
    }
}

/// Dónde empieza cada letra de un archivo.
pub(crate) fn caras(a: &Archivo<'_>) -> Vec<u32> {
    let Some(c) = a.leer(0, 12) else { return Vec::new() };
    if c.starts_with(b"ttcf") {
        let n = u32_en(&c, 8).unwrap_or(0).min(64) as usize;
        let Some(d) = a.leer(12, 4 * n) else { return Vec::new() };
        return (0..n).filter_map(|k| u32_en(&d, 4 * k)).collect();
    }
    match u32_en(&c, 0) {
        Some(0x0001_0000 | 0x4F54_544F | 0x7472_7565) => alloc::vec![0],
        _ => Vec::new(),
    }
}

/// Las tablas de una letra: (nombre, desde, largo).
pub(crate) struct Tablas(Vec<([u8; 4], u32, u32)>);

impl Tablas {
    pub fn leer(a: &Archivo<'_>, base: u32) -> Option<Tablas> {
        let c = a.leer(base as usize, 12)?;
        let n = usize::from(u16_en(&c, 4)?.min(128));
        let d = a.leer(base as usize + 12, 16 * n)?;
        Some(Tablas(
            (0..n)
                .filter_map(|k| {
                    let e = 16 * k;
                    Some((d.get(e..e + 4)?.try_into().ok()?, u32_en(&d, e + 8)?, u32_en(&d, e + 12)?))
                })
                .collect(),
        ))
    }

    pub fn tiene(&self, nombre: &[u8; 4]) -> bool {
        self.0.iter().any(|t| &t.0 == nombre && t.2 > 0)
    }

    /// La tabla entera; vacía si no está o no cabe.
    pub fn cargar(&self, a: &Archivo<'_>, nombre: &[u8; 4]) -> Vec<u8> {
        self.0
            .iter()
            .find(|t| &t.0 == nombre && t.2 > 0)
            .and_then(|t| a.leer(t.1 as usize, t.2 as usize))
            .unwrap_or_default()
    }
}

/// Lo que se sabe de una letra de la máquina sin abrirla entera.
pub(crate) struct Info {
    pub ruta: String,
    pub base: u32,
    /// Sus nombres de familia (el primero, el que se muestra).
    pub familias: Vec<String>,
    pub peso: u16,
    /// Los pesos que da una fuente variable.
    pub pesos: Option<(u16, u16)>,
    pub cursiva: bool,
    pub color: bool,
    pub fija: bool,
    /// Su `cmap`, cuando hizo falta.
    pub cmap: Option<Vec<u8>>,
}

/// El nombre `id` de la tabla `name`, el inglés si hay.
fn nombre(d: &[u8], id: u16) -> Option<String> {
    let n = usize::from(u16_en(d, 2)?.min(512));
    let cadenas = usize::from(u16_en(d, 4)?);
    let mut mejor: Option<(u8, String)> = None;
    for k in 0..n {
        let e = 6 + 12 * k;
        if u16_en(d, e + 6)? != id {
            continue;
        }
        let (plataforma, idioma) = (u16_en(d, e)?, u16_en(d, e + 4)?);
        let (largo, desde) = (usize::from(u16_en(d, e + 8)?), usize::from(u16_en(d, e + 10)?));
        let Some(b) = d.get(cadenas + desde..cadenas + desde + largo.min(256)) else { continue };
        let (nota, texto): (u8, String) = match plataforma {
            0 | 3 => {
                let t = char::decode_utf16(b.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])))
                    .map(|c| c.unwrap_or('\u{fffd}'))
                    .collect();
                (if idioma == 0x409 { 3 } else { 2 }, t)
            }
            1 => (1, b.iter().map(|&c| char::from(c)).collect()),
            _ => continue,
        };
        if mejor.as_ref().is_none_or(|m| nota > m.0) {
            mejor = Some((nota, texto));
        }
    }
    mejor.map(|m| m.1).filter(|t| !t.is_empty())
}

pub(crate) fn indexar(lector: &dyn Lector, ruta: &str) -> Vec<Info> {
    let a = Archivo::nuevo(lector, ruta);
    caras(&a)
        .into_iter()
        .filter_map(|base| {
            let t = Tablas::leer(&a, base)?;
            let name = t.cargar(&a, b"name");
            let mut familias: Vec<String> = [16, 1].iter().filter_map(|&id| nombre(&name, id)).collect();
            familias.dedup();
            if familias.is_empty() {
                return None;
            }
            let os2 = t.cargar(&a, b"OS/2");
            let head = t.cargar(&a, b"head");
            let estilo = u16_en(&head, 44).unwrap_or(0);
            let peso = u16_en(&os2, 4).filter(|&p| (1..=1000).contains(&p)).unwrap_or(if estilo & 1 != 0 { 700 } else { 400 });
            let seleccion = u16_en(&os2, 62).unwrap_or(0);
            let cursiva = seleccion & 0x201 != 0 || estilo & 2 != 0;
            let pesos = t.tiene(b"fvar").then(|| t.cargar(&a, b"fvar")).and_then(|f| {
                variacion::ejes(&f)
                    .into_iter()
                    .find(|e| &e.0 == b"wght")
                    .map(|e| (e.1.clamp(1.0, 1000.0) as u16, e.3.clamp(1.0, 1000.0) as u16))
            });
            let color = t.tiene(b"CBDT") || t.tiene(b"sbix") || t.tiene(b"COLR");
            let post = t.cargar(&a, b"post");
            let fija = u32_en(&post, 12).is_some_and(|v| v != 0);
            Some(Info { ruta: String::from(ruta), base, familias, peso, pesos, cursiva, color, fija, cmap: None })
        })
        .collect()
}
