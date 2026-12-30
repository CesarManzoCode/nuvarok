//! Una letra abierta: sus medidas, sus contornos, sus dibujos en color y las tablas
//! con que se forma el texto.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cell::RefCell;

use rasterizar::camino::{Camino, Matriz};
use rasterizar::fuentes::cff::Cff;
use rasterizar::fuentes::truetype::{TrueType, glifo_en_cmap};
use rasterizar::fuentes::variacion::Variacion;

use crate::Lector;
use crate::formar::Preparadas;
use crate::sfnt::{Archivo, Info, Tablas, i16_en, u16_en};

pub(crate) enum Contornos {
    Cuadraticos(TrueType),
    Cubicos(Cff),
    Ninguno,
}

pub(crate) enum Color {
    /// `CBLC` y `CBDT`: un PNG por glifo y tamaño.
    Mapas { indice: Vec<u8>, datos: Vec<u8> },
    Sbix(Vec<u8>),
    /// `COLR` y `CPAL`: capas de contornos, cada una de un color.
    Capas { colr: Vec<u8>, cpal: Vec<u8> },
    Ninguno,
}

pub(crate) struct Cara {
    pub unidades: i32,
    pub glifos: u16,
    cmap: Vec<u8>,
    /// Lo ya buscado en `cmap`, de 256 en 256 caracteres: el glifo, `SIN_GLIFO` o
    /// `SIN_BUSCAR`.
    hallados: RefCell<BTreeMap<u32, Box<[u32; 256]>>>,
    hmtx: Vec<u8>,
    anchos: u16,
    pub subida: i32,
    /// Positiva hacia abajo.
    pub bajada: i32,
    pub hueco: i32,
    pub contornos: Contornos,
    pub color: Color,
    pub gsub: Vec<u8>,
    pub gpos: Vec<u8>,
    pub gdef: Vec<u8>,
    pub kern: Vec<u8>,
    pub preparadas: Preparadas,
    fvar: Vec<u8>,
    avar: Vec<u8>,
    gvar: Vec<u8>,
}

const SIN_BUSCAR: u32 = u32::MAX;
const SIN_GLIFO: u32 = u32::MAX - 1;

/// Un `sfnt` con solo las tablas dadas, para quien lee el archivo entero.
fn armar(tablas: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let n = tablas.len();
    let total: usize = tablas.iter().map(|t| t.1.len()).sum();
    let mut v = Vec::with_capacity(12 + 16 * n + total);
    v.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    v.extend_from_slice(&(n as u16).to_be_bytes());
    v.extend_from_slice(&[0; 6]);
    let mut desde = 12 + 16 * n;
    for (nombre, datos) in tablas {
        v.extend_from_slice(nombre);
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&(desde as u32).to_be_bytes());
        v.extend_from_slice(&(datos.len() as u32).to_be_bytes());
        desde += datos.len();
    }
    for (_, datos) in tablas {
        v.extend_from_slice(datos);
    }
    v
}

impl Cara {
    pub fn abrir(lector: &dyn Lector, info: &Info) -> Option<Cara> {
        let a = Archivo::nuevo(lector, &info.ruta);
        let t = Tablas::leer(&a, info.base)?;
        let cargar = |n: &[u8; 4]| t.cargar(&a, n);
        let (head, hhea, maxp, os2) = (cargar(b"head"), cargar(b"hhea"), cargar(b"maxp"), cargar(b"OS/2"));
        let unidades = i32::from(u16_en(&head, 18)?.clamp(16, 16384));
        let glifos = u16_en(&maxp, 4).unwrap_or(0);
        let (cmap, hmtx) = (cargar(b"cmap"), cargar(b"hmtx"));
        let anchos = u16_en(&hhea, 34).unwrap_or(0);
        let de = |d: &[u8], i| i32::from(i16_en(d, i).unwrap_or(0));
        let (mut subida, mut bajada, mut hueco) = (de(&hhea, 4), -de(&hhea, 6), de(&hhea, 8));
        if u16_en(&os2, 62).is_some_and(|s| s & 0x80 != 0) || (subida == 0 && bajada == 0) {
            (subida, bajada, hueco) = (de(&os2, 68), -de(&os2, 70), de(&os2, 72));
        }
        if subida == 0 && bajada == 0 {
            (subida, bajada) = (de(&os2, 74), de(&os2, 76));
        }
        if subida + bajada <= 0 {
            (subida, bajada) = (unidades * 4 / 5, unidades / 5);
        }
        let contornos = if t.tiene(b"glyf") {
            let (loca, glyf) = (cargar(b"loca"), cargar(b"glyf"));
            let sfnt = armar(&[
                (*b"head", &head),
                (*b"maxp", &maxp),
                (*b"hhea", &hhea),
                (*b"hmtx", &hmtx),
                (*b"loca", &loca),
                (*b"glyf", &glyf),
            ]);
            TrueType::leer(sfnt).map_or(Contornos::Ninguno, Contornos::Cuadraticos)
        } else if t.tiene(b"CFF ") {
            Cff::leer(cargar(b"CFF ")).map_or(Contornos::Ninguno, Contornos::Cubicos)
        } else {
            Contornos::Ninguno
        };
        let color = if t.tiene(b"CBDT") {
            Color::Mapas { indice: cargar(b"CBLC"), datos: cargar(b"CBDT") }
        } else if t.tiene(b"sbix") {
            Color::Sbix(cargar(b"sbix"))
        } else if t.tiene(b"COLR") {
            Color::Capas { colr: cargar(b"COLR"), cpal: cargar(b"CPAL") }
        } else {
            Color::Ninguno
        };
        let variable = t.tiene(b"fvar") && t.tiene(b"gvar");
        let si = |n: &[u8; 4]| if variable { cargar(n) } else { Vec::new() };
        let (gsub, gpos) = (cargar(b"GSUB"), cargar(b"GPOS"));
        Some(Cara {
            unidades,
            glifos,
            cmap,
            hallados: RefCell::new(BTreeMap::new()),
            hmtx,
            anchos,
            subida,
            bajada,
            hueco: hueco.max(0),
            contornos,
            color,
            preparadas: Preparadas::nuevas(&gsub, &gpos),
            gsub,
            gpos,
            gdef: cargar(b"GDEF"),
            kern: cargar(b"kern"),
            fvar: si(b"fvar"),
            avar: si(b"avar"),
            gvar: si(b"gvar"),
        })
    }

    pub fn glifo(&self, c: char) -> Option<u16> {
        let u = u32::from(c);
        let mut hallados = self.hallados.borrow_mut();
        let v = &mut hallados.entry(u >> 8).or_insert_with(|| Box::new([SIN_BUSCAR; 256]))[(u & 255) as usize];
        if *v == SIN_BUSCAR {
            *v = glifo_en_cmap(&self.cmap, u).map_or(SIN_GLIFO, u32::from);
        }
        u16::try_from(*v).ok()
    }

    pub fn variacion(&self, peso: u16) -> Option<Variacion> {
        if self.gvar.is_empty() {
            return None;
        }
        Variacion::nueva(&self.fvar, &self.avar, self.gvar.clone(), &[(*b"wght", f64::from(peso))])
    }

    /// El avance en unidades de la fuente.
    pub fn avance(&self, gid: u16, v: Option<&Variacion>) -> i32 {
        if self.anchos == 0 {
            return self.unidades / 2;
        }
        let k = usize::from(gid.min(self.anchos - 1));
        let base = i32::from(u16_en(&self.hmtx, 4 * k).unwrap_or(0));
        match (&self.contornos, v) {
            (Contornos::Cuadraticos(t), Some(v)) => base.saturating_add(t.delta_avance(gid, v) as i32).max(0),
            _ => base,
        }
    }

    /// El contorno del glifo, con `px` píxeles por cuadratín, el origen en la línea
    /// base y el eje y hacia abajo. `sesgo` inclina (la cursiva que no hay).
    pub fn contorno(&self, gid: u16, px: f64, sesgo: f64, v: Option<&Variacion>) -> Camino {
        let mut camino = Camino::default();
        match &self.contornos {
            Contornos::Cuadraticos(t) => {
                let s = px / f64::from(self.unidades);
                let m = Matriz::nueva(s, 0.0, s * sesgo, -s, 0.0, 0.0);
                match v {
                    Some(v) => t.contorno_variado(gid, &m, &mut camino, v),
                    None => t.contorno(gid, &m, &mut camino),
                }
            }
            Contornos::Cubicos(c) => {
                c.contorno(gid, &Matriz::nueva(px, 0.0, px * sesgo, -px, 0.0, 0.0), &mut camino);
            }
            Contornos::Ninguno => {}
        }
        camino
    }
}
