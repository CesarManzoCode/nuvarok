//! Los glifos ya dibujados, con cobertura de 8 bits o en color. Aquí va la coma
//! flotante: solo al crear cada uno.

use alloc::vec::Vec;

use rasterizar::camino::{Camino, Matriz};
use rasterizar::fuentes::variacion::Variacion;
use rasterizar::lienzo::{Regla, cobertura};
use rasterizar::numeros::piso;

use crate::cara::{Cara, Color};
use crate::imagen;
use crate::sfnt::{u16_en, u32_en};

/// Lo más que mide un glifo por lado.
const MAX_LADO: usize = 1024;

pub(crate) enum Datos {
    Cobertura(Vec<u8>),
    Color(Vec<u32>),
    /// Coberturas de la misma caja, cada una con su color (`None`: el del texto).
    Capas(Vec<(Option<u32>, Vec<u8>)>),
}

pub(crate) struct Glifo {
    /// De dónde empieza, respecto del origen en la línea base.
    pub x: i32,
    pub y: i32,
    pub ancho: i32,
    pub alto: i32,
    pub datos: Datos,
}

impl Glifo {
    pub fn vacio() -> Glifo {
        Glifo { x: 0, y: 0, ancho: 0, alto: 0, datos: Datos::Cobertura(Vec::new()) }
    }

    pub fn bytes(&self) -> usize {
        64 + match &self.datos {
            Datos::Cobertura(v) => v.len(),
            Datos::Color(v) => 4 * v.len(),
            Datos::Capas(v) => v.iter().map(|c| c.1.len()).sum(),
        }
    }
}

/// Ensancha `n` 1/256 de píxel hacia la derecha (la negrita que no hay).
fn engrosar(c: &[u8], ancho: usize, alto: usize, n: u32) -> (Vec<u8>, usize) {
    let enteros = (n / 256) as usize;
    let resto = n % 256;
    let nuevo = ancho + enteros + 1;
    let mut salida = alloc::vec![0u8; nuevo * alto];
    for y in 0..alto {
        let fila = &c[y * ancho..(y + 1) * ancho];
        for x in 0..nuevo {
            let mut v = 0u32;
            for s in 0..=enteros {
                v = v.max(x.checked_sub(s).and_then(|i| fila.get(i)).map_or(0, |&p| u32::from(p)));
            }
            let parte = x.checked_sub(enteros + 1).and_then(|i| fila.get(i)).map_or(0, |&p| u32::from(p) * resto / 256);
            salida[y * nuevo + x] = v.max(parte) as u8;
        }
    }
    (salida, nuevo)
}

/// La caja en píxeles de unos caminos ya puestos en la hoja.
fn caja(caminos: &[Camino]) -> Option<(i32, i32, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for c in caminos {
        for p in c.poligonos(&Matriz::IDENTIDAD).lista() {
            for &(x, y) in p {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (x0, y0) = (x0 >> 8, y0 >> 8);
    let (w, h) = (((x1 + 255) >> 8) - x0, ((y1 + 255) >> 8) - y0);
    ((w as usize) <= MAX_LADO && (h as usize) <= MAX_LADO).then_some((x0, y0, w as usize, h as usize))
}

fn pintar(c: &Camino, x0: i32, y0: i32, w: usize, h: usize) -> Vec<u8> {
    let c = c.transformado(&Matriz::traslacion(f64::from(-x0), f64::from(-y0)));
    let mut v = cobertura(&c.poligonos(&Matriz::IDENTIDAD), Regla::Enrollado, 0, 0, w, h);
    v.resize(w * h, 0);
    v
}

/// Cómo se quiere el glifo.
pub(crate) struct Forma<'a> {
    /// Píxeles por cuadratín.
    pub px: f64,
    /// Cuánto engrosar, en 1/256 de píxel; 0 si no.
    pub negrita: u32,
    pub cursiva: bool,
    pub variacion: Option<&'a Variacion>,
}

pub(crate) fn crear(cara: &Cara, gid: u16, f: &Forma<'_>) -> Glifo {
    if let Some(g) = en_color(cara, gid, f) {
        return g;
    }
    let sesgo = if f.cursiva { 0.2 } else { 0.0 };
    let c = cara.contorno(gid, f.px, sesgo, f.variacion);
    let Some((x, y, w, h)) = caja(core::slice::from_ref(&c)) else { return Glifo::vacio() };
    let mut v = pintar(&c, x, y, w, h);
    let mut ancho = w;
    if f.negrita > 0 {
        (v, ancho) = engrosar(&v, w, h, f.negrita);
    }
    Glifo { x, y, ancho: ancho as i32, alto: h as i32, datos: Datos::Cobertura(v) }
}

fn en_color(cara: &Cara, gid: u16, f: &Forma<'_>) -> Option<Glifo> {
    match &cara.color {
        Color::Mapas { indice, datos } => {
            let (png, ppem, bx, by) = de_mapas(indice, datos, gid, f.px)?;
            escalado(png, f.px / f64::from(ppem), bx, -by, false)
        }
        Color::Sbix(t) => {
            let (png, ppem, ox, oy) = de_sbix(t, cara.glifos, gid, f.px)?;
            // El origen es la esquina de abajo.
            escalado(png, f.px / f64::from(ppem), ox, -oy, true)
        }
        Color::Capas { colr, cpal } => de_capas(cara, colr, cpal, gid, f),
        Color::Ninguno => None,
    }
}

/// Un PNG llevado a su tamaño. (x, y) es su esquina en píxeles del original; con
/// `abajo`, la de abajo.
fn escalado(png: &[u8], factor: f64, x: i32, y: i32, abajo: bool) -> Option<Glifo> {
    let img = imagen::png_argb(png).ok()?;
    let medida = |v: u32| (piso(f64::from(v) * factor + 0.5) as usize).clamp(1, MAX_LADO) as u32;
    let (w, h) = (medida(img.0), medida(img.1));
    let pixeles = imagen::escalar(&img.2, img.0, img.1, w, h);
    let lleva = |v: i32| piso(f64::from(v) * factor + 0.5) as i32;
    let y = if abajo { lleva(y) - h as i32 } else { lleva(y) };
    Some(Glifo { x: lleva(x), y, ancho: w as i32, alto: h as i32, datos: Datos::Color(pixeles) })
}

/// De `CBLC`/`CBDT`: (PNG, ppem, apoyo x, apoyo y).
fn de_mapas<'a>(indice: &[u8], datos: &'a [u8], gid: u16, px: f64) -> Option<(&'a [u8], u8, i32, i32)> {
    let n = u32_en(indice, 4)?.min(64) as usize;
    // Los tamaños que tienen el glifo: el menor que alcanza o el mayor.
    let mut elegido: Option<(usize, u8)> = None;
    for k in 0..n {
        let e = 8 + 48 * k;
        if gid < u16_en(indice, e + 40)? || gid > u16_en(indice, e + 42)? {
            continue;
        }
        let ppem = *indice.get(e + 45)?;
        let mejor = |otro: u8| {
            let (a, b) = (f64::from(ppem), f64::from(otro));
            if b >= px { a >= px && a < b } else { a > b }
        };
        if ppem > 0 && elegido.is_none_or(|(_, o)| mejor(o)) {
            elegido = Some((e, ppem));
        }
    }
    let (e, ppem) = elegido?;
    let lista = u32_en(indice, e)? as usize;
    let cuantas = u32_en(indice, e + 8)?.min(4096) as usize;
    for k in 0..cuantas {
        let r = lista + 8 * k;
        let (primero, ultimo) = (u16_en(indice, r)?, u16_en(indice, r + 2)?);
        if gid < primero || gid > ultimo {
            continue;
        }
        let s = lista + u32_en(indice, r + 4)? as usize;
        let (formato, imagen, base) = (u16_en(indice, s)?, u16_en(indice, s + 2)?, u32_en(indice, s + 4)? as usize);
        let k = usize::from(gid - primero);
        let medidas = |p: usize| Some((i32::from(*indice.get(p + 2)? as i8), i32::from(*indice.get(p + 3)? as i8)));
        let mut comunes = None;
        let desde = match formato {
            1 => {
                let (a, b) = (u32_en(indice, s + 8 + 4 * k)?, u32_en(indice, s + 12 + 4 * k)?);
                if a >= b {
                    return None;
                }
                a as usize
            }
            3 => {
                let (a, b) = (u16_en(indice, s + 8 + 2 * k)?, u16_en(indice, s + 10 + 2 * k)?);
                if a >= b {
                    return None;
                }
                usize::from(a)
            }
            2 => {
                comunes = medidas(s + 12);
                (u32_en(indice, s + 8)? as usize).checked_mul(k)?
            }
            4 => {
                let n = u32_en(indice, s + 8)?.min(65536) as usize;
                let j = (0..n).find(|&j| u16_en(indice, s + 12 + 4 * j) == Some(gid))?;
                usize::from(u16_en(indice, s + 14 + 4 * j)?)
            }
            5 => {
                comunes = medidas(s + 12);
                let n = u32_en(indice, s + 20)?.min(65536) as usize;
                let j = (0..n).find(|&j| u16_en(indice, s + 24 + 2 * j) == Some(gid))?;
                (u32_en(indice, s + 8)? as usize).checked_mul(j)?
            }
            _ => return None,
        };
        let d = datos.get(base.checked_add(desde)?..)?;
        let (apoyo, cuerpo) = match imagen {
            17 => ((i32::from(*d.get(2)? as i8), i32::from(*d.get(3)? as i8)), 5),
            18 => ((i32::from(*d.get(2)? as i8), i32::from(*d.get(3)? as i8)), 8),
            19 => (comunes?, 0),
            _ => return None,
        };
        let largo = u32_en(d, cuerpo)? as usize;
        return Some((d.get(cuerpo + 4..(cuerpo + 4).checked_add(largo)?)?, ppem, apoyo.0, apoyo.1));
    }
    None
}

/// De `sbix`: (PNG, ppem, origen x, origen y).
fn de_sbix(t: &[u8], glifos: u16, gid: u16, px: f64) -> Option<(&[u8], u16, i32, i32)> {
    if gid >= glifos {
        return None;
    }
    let n = u32_en(t, 4)?.min(64) as usize;
    let mut elegido: Option<(usize, u16)> = None;
    for k in 0..n {
        let s = u32_en(t, 8 + 4 * k)? as usize;
        let ppem = u16_en(t, s)?;
        let mejor = |otro: u16| {
            let (a, b) = (f64::from(ppem), f64::from(otro));
            if b >= px { a >= px && a < b } else { a > b }
        };
        if ppem > 0 && elegido.is_none_or(|(_, o)| mejor(o)) {
            elegido = Some((s, ppem));
        }
    }
    let (s, ppem) = elegido?;
    let mut gid = gid;
    for _ in 0..3 {
        let k = usize::from(gid);
        let (a, b) = (u32_en(t, s + 4 + 4 * k)? as usize, u32_en(t, s + 8 + 4 * k)? as usize);
        let d = t.get(s.checked_add(a)?..s.checked_add(b)?)?;
        if d.len() < 8 {
            return None;
        }
        match &d[4..8] {
            b"dupe" => gid = u16_en(d, 8)?,
            b"png " => {
                let origen = |i| u16_en(d, i).map(|v| i32::from(v as i16));
                return Some((&d[8..], ppem, origen(0)?, origen(2)?));
            }
            _ => return None,
        }
        if gid >= glifos {
            return None;
        }
    }
    None
}

fn de_capas(cara: &Cara, colr: &[u8], cpal: &[u8], gid: u16, f: &Forma<'_>) -> Option<Glifo> {
    let n = usize::from(u16_en(colr, 2)?);
    let base = u32_en(colr, 4)? as usize;
    let capas = u32_en(colr, 8)? as usize;
    let (mut a, mut z) = (0, n);
    let (primera, cuantas) = loop {
        if a >= z {
            return None;
        }
        let m = (a + z) / 2;
        let e = base + 6 * m;
        match u16_en(colr, e)? {
            v if v < gid => a = m + 1,
            v if v > gid => z = m,
            _ => break (usize::from(u16_en(colr, e + 2)?), usize::from(u16_en(colr, e + 4)?.min(64))),
        }
    };
    // La primera paleta; los colores van como azul, verde, rojo, alfa.
    let registros = u32_en(cpal, 8)? as usize;
    let paleta = usize::from(u16_en(cpal, 12)?);
    let mut caminos = Vec::new();
    let mut colores = Vec::new();
    let sesgo = if f.cursiva { 0.2 } else { 0.0 };
    for k in 0..cuantas {
        let e = capas + 4 * (primera + k);
        let (glifo, indice) = (u16_en(colr, e)?, u16_en(colr, e + 2)?);
        colores.push(if indice == 0xFFFF {
            None
        } else {
            let c = cpal.get(registros + 4 * (paleta + usize::from(indice))..)?.get(..4)?;
            Some(u32::from_be_bytes([c[3], c[2], c[1], c[0]]))
        });
        caminos.push(cara.contorno(glifo, f.px, sesgo, f.variacion));
    }
    let (x, y, w, h) = caja(&caminos)?;
    let lista = colores.into_iter().zip(&caminos).map(|(color, c)| (color, pintar(c, x, y, w, h))).collect();
    Some(Glifo { x, y, ancho: w as i32, alto: h as i32, datos: Datos::Capas(lista) })
}

/// Un glifo de la letra de puntos a `alto` píxeles: cada píxel, lo que cubre del
/// original de 8×16.
pub(crate) fn de_puntos(c: char, alto: i32, negrita: bool, cursiva: bool) -> Glifo {
    let alto = alto.clamp(1, MAX_LADO as i32) as usize;
    let ancho = (alto / 2).max(1);
    let bits = comun::fuente::glifo(c);
    let mut v = alloc::vec![0u8; ancho * alto];
    for y in 0..alto {
        // En unidades de 1/ancho×alto de píxel de origen.
        let (ya, yz) = (y * 16, (y + 1) * 16);
        for x in 0..ancho {
            let (xa, xz) = (x * 8, (x + 1) * 8);
            let mut suma = 0usize;
            for sy in ya / alto..yz.div_ceil(alto).min(16) {
                let h = yz.min((sy + 1) * alto) - ya.max(sy * alto);
                for sx in xa / ancho..xz.div_ceil(ancho).min(8) {
                    if bits[sy] & (0x80 >> sx) != 0 {
                        suma += h * (xz.min((sx + 1) * ancho) - xa.max(sx * ancho));
                    }
                }
            }
            v[y * ancho + x] = (suma * 255 / (16 * 8)).min(255) as u8;
        }
    }
    let mut w = ancho;
    if cursiva {
        let margen = alto / 5;
        let mut s = alloc::vec![0u8; (ancho + margen) * alto];
        for y in 0..alto {
            let corre = (alto - 1 - y) / 5;
            let corre = corre.min(margen);
            s[y * (ancho + margen) + corre..][..ancho].copy_from_slice(&v[y * ancho..(y + 1) * ancho]);
        }
        (v, w) = (s, ancho + margen);
    }
    if negrita {
        (v, w) = engrosar(&v, w, alto, (alto as u32 * 256 / 16).max(128));
    }
    let subida = ((alto * 13 + 8) / 16) as i32;
    Glifo { x: 0, y: -subida, ancho: w as i32, alto: alto as i32, datos: Datos::Cobertura(v) }
}
