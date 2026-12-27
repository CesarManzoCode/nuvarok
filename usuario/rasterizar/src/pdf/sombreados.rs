//! Los sombreados de PDF (§8.7.4): por función, axial, radial y las mallas de
//! triángulos y de parches (tipos 1 a 7).

use alloc::string::String;
use alloc::vec::Vec;

use super::colores::{self, Espacio};
use super::documento::Documento;
use super::funciones::{self, Funcion};
use super::objetos::{Dicc, Objeto};
use crate::camino::{Camino, Matriz};
use crate::lienzo::{Lienzo, Mezcla, Recorte, Regla};
use crate::numeros::{absoluto, piso, raiz, techo};

/// Los triángulos que se pintan de una malla como mucho.
const TRIANGULOS: usize = 200_000;

pub struct Donde<'a> {
    pub recorte: &'a Recorte,
    pub opacidad: u8,
    pub mezcla: Mezcla,
}

/// El color de un parámetro, con una tabla ya calculada.
struct Tabla {
    desde: f64,
    paso: f64,
    colores: Vec<[u8; 3]>,
}

impl Tabla {
    fn nueva(espacio: &Espacio, funcion: &Funcion, desde: f64, hasta: f64) -> Tabla {
        const N: usize = 512;
        let mut salida = Vec::new();
        let colores = (0..N)
            .map(|i| {
                let t = desde + (hasta - desde) * i as f64 / (N - 1) as f64;
                funcion.evaluar(&[t], &mut salida);
                espacio.a_rgb(&salida)
            })
            .collect();
        let largo = hasta - desde;
        Tabla { desde, paso: if largo == 0.0 { 0.0 } else { (N - 1) as f64 / largo }, colores }
    }

    fn en(&self, t: f64) -> [u8; 3] {
        let i = ((t - self.desde) * self.paso + 0.5).max(0.0) as usize;
        self.colores[i.min(self.colores.len() - 1)]
    }
}

/// Pinta el sombreado; `m` lleva su espacio a la hoja.
pub fn pintar(
    doc: &Documento,
    lienzo: &mut Lienzo,
    sombra: &Objeto,
    recursos: &Dicc,
    m: Matriz,
    donde: Donde,
    con_fondo: bool,
) -> Result<(), String> {
    let mal = || String::from("sombreado de PDF dañado");
    let sombra = doc.resolver(sombra);
    let d = sombra.dicc().ok_or_else(mal)?;
    let numeros = |k: &str| doc.numeros(&doc.de(d, k));
    let tipo = doc.de(d, "ShadingType").entero().ok_or_else(mal)?;
    let espacio = colores::leer(doc, d.obtener("ColorSpace").ok_or_else(mal)?, recursos, 0)?;
    let mut recorte = donde.recorte.clone();
    if let [a, b, c, e] = numeros("BBox")[..] {
        let mut caja = Camino::default();
        caja.rectangulo(a, b, c - a, e - b);
        recorte = lienzo.cortar(&caja.poligonos(&m), Regla::Enrollado, &recorte);
    }
    if con_fondo {
        let fondo = numeros("Background");
        if !fondo.is_empty() {
            let c = espacio.a_rgb(&fondo);
            lienzo.sombrear(&recorte, donde.opacidad, donde.mezcla, |_, _| Some(c));
        }
    }
    let funcion = match d.obtener("Function") {
        Some(f) => Some(funciones::leer(doc, f, 0)?),
        None => None,
    };
    let inversa = m.inversa().ok_or_else(mal)?;
    match tipo {
        1 => {
            let funcion = funcion.ok_or_else(mal)?;
            let dominio = match numeros("Domain")[..] {
                [a, b, c, e] => [a, b, c, e],
                _ => [0.0, 1.0, 0.0, 1.0],
            };
            let propia = match numeros("Matrix")[..] {
                [a, b, c, e, f, g] => Matriz::nueva(a, b, c, e, f, g),
                _ => Matriz::IDENTIDAD,
            };
            let inversa = propia.luego(&m).inversa().ok_or_else(mal)?;
            // Por celdas de 4×4 píxeles: evaluar la función en cada uno cuesta.
            let mut salida = Vec::new();
            let mut ultima = (i64::MIN, i64::MIN, None);
            lienzo.sombrear(&recorte, donde.opacidad, donde.mezcla, |x, y| {
                let celda = ((x / 4.0) as i64, (y / 4.0) as i64);
                if (ultima.0, ultima.1) != celda {
                    let (u, v) = inversa.aplicar(x, y);
                    let dentro = u >= dominio[0] && u <= dominio[1] && v >= dominio[2] && v <= dominio[3];
                    let color = dentro.then(|| {
                        funcion.evaluar(&[u, v], &mut salida);
                        espacio.a_rgb(&salida)
                    });
                    ultima = (celda.0, celda.1, color);
                }
                ultima.2
            });
        }
        2 | 3 => {
            let funcion = funcion.ok_or_else(mal)?;
            let c = numeros("Coords");
            let dominio = match numeros("Domain")[..] {
                [a, b] => (a, b),
                _ => (0.0, 1.0),
            };
            let extender = doc.de(d, "Extend");
            let extender = extender.lista().unwrap_or(&[]);
            let si = |i: usize| matches!(extender.get(i), Some(Objeto::Logico(true)));
            let (antes, despues) = (si(0), si(1));
            let tabla = Tabla::nueva(&espacio, &funcion, dominio.0, dominio.1);
            // El parámetro s en [0, 1] de un punto, o nada.
            let acotado = |s: f64| {
                if s < 0.0 {
                    antes.then_some(0.0)
                } else if s > 1.0 {
                    despues.then_some(1.0)
                } else {
                    Some(s)
                }
            };
            let color = |s: f64| tabla.en(dominio.0 + s * (dominio.1 - dominio.0));
            if tipo == 2 {
                let [x0, y0, x1, y1] = c[..] else { return Err(mal()) };
                let (dx, dy) = (x1 - x0, y1 - y0);
                let largo = dx * dx + dy * dy;
                if largo == 0.0 {
                    return Ok(());
                }
                lienzo.sombrear(&recorte, donde.opacidad, donde.mezcla, |x, y| {
                    let (u, v) = inversa.aplicar(x, y);
                    acotado(((u - x0) * dx + (v - y0) * dy) / largo).map(color)
                });
            } else {
                let [x0, y0, r0, x1, y1, r1] = c[..] else { return Err(mal()) };
                let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
                let a = dx * dx + dy * dy - dr * dr;
                lienzo.sombrear(&recorte, donde.opacidad, donde.mezcla, |x, y| {
                    let (u, v) = inversa.aplicar(x, y);
                    let (px, py) = (u - x0, v - y0);
                    // |p − s·d| = r0 + s·dr: se toma la mayor s con radio no negativo.
                    let b = px * dx + py * dy + r0 * dr;
                    let cc = px * px + py * py - r0 * r0;
                    let raices = if absoluto(a) < 1e-9 {
                        if absoluto(b) < 1e-9 {
                            return None;
                        }
                        [cc / (2.0 * b), cc / (2.0 * b)]
                    } else {
                        let disc = b * b - a * cc;
                        if disc < 0.0 {
                            return None;
                        }
                        let q = raiz(disc);
                        let (s1, s2) = ((b + q) / a, (b - q) / a);
                        [s1.max(s2), s1.min(s2)]
                    };
                    raices.into_iter().filter(|&s| r0 + s * dr >= 0.0).find_map(acotado).map(color)
                });
            }
        }
        4..=7 => {
            let Objeto::Flujo(f) = &sombra else { return Err(mal()) };
            let datos = doc.datos(f)?.bytes;
            let entero = |k: &str, def: i64| doc.de(d, k).entero().unwrap_or(def);
            let n = if funcion.is_some() { 1 } else { espacio.componentes() };
            let mut lector = Malla {
                datos: &datos,
                pos: 0,
                bits_de_marca: entero("BitsPerFlag", 8).clamp(1, 8) as u32,
                bits_de_punto: entero("BitsPerCoordinate", 16).clamp(1, 32) as u32,
                bits_de_color: entero("BitsPerComponent", 8).clamp(1, 16) as u32,
                decode: numeros("Decode"),
                componentes: n,
                m,
            };
            if n == 0 || n > 8 || lector.decode.len() < 4 + 2 * n {
                return Err(mal());
            }
            let tabla = funcion.as_ref().map(|f| Tabla::nueva(&espacio, f, lector.decode[4], lector.decode[5]));
            let mut pintor = Pintor { lienzo, recorte: &recorte, donde, espacio: &espacio, tabla, pintados: 0 };
            match tipo {
                4 => lector.triangulos(&mut pintor),
                5 => lector.rejilla(&mut pintor, entero("VerticesPerRow", 2).clamp(2, 10_000) as usize),
                _ => lector.parches(&mut pintor, tipo == 7),
            }
        }
        _ => return Err(mal()),
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Vertice {
    /// Ya en la hoja.
    x: f64,
    y: f64,
    color: [f64; 8],
}

struct Pintor<'a, 'b> {
    lienzo: &'a mut Lienzo,
    recorte: &'a Recorte,
    donde: Donde<'b>,
    espacio: &'a Espacio,
    tabla: Option<Tabla>,
    pintados: usize,
}

impl Pintor<'_, '_> {
    fn triangulo(&mut self, v: [Vertice; 3]) {
        self.pintados += 1;
        if self.pintados > TRIANGULOS {
            return;
        }
        let [a, b, c] = v;
        let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
        if !(absoluto(area) > 1e-9) {
            return;
        }
        let mut r = self.recorte.clone();
        let acotar = |v: f64, max: usize| (v.max(0.0).min(1e9) as usize).min(max);
        r.x0 = r.x0.max(acotar(piso(a.x.min(b.x).min(c.x)), r.x1));
        r.y0 = r.y0.max(acotar(piso(a.y.min(b.y).min(c.y)), r.y1));
        r.x1 = r.x1.min(acotar(techo(a.x.max(b.x).max(c.x)), r.x1));
        r.y1 = r.y1.min(acotar(techo(a.y.max(b.y).max(c.y)), r.y1));
        if r.x0 >= r.x1 || r.y0 >= r.y1 {
            return;
        }
        let (espacio, tabla) = (self.espacio, &self.tabla);
        let n = if tabla.is_some() { 1 } else { espacio.componentes().min(8) };
        self.lienzo.sombrear(&r, self.donde.opacidad, self.donde.mezcla, |x, y| {
            let p = ((b.x - x) * (c.y - y) - (c.x - x) * (b.y - y)) / area;
            let q = ((c.x - x) * (a.y - y) - (a.x - x) * (c.y - y)) / area;
            let s = 1.0 - p - q;
            // Un margen para que no queden rendijas entre vecinos.
            if p < -0.002 || q < -0.002 || s < -0.002 {
                return None;
            }
            let mut color = [0.0; 8];
            for k in 0..n {
                color[k] = p * a.color[k] + q * b.color[k] + s * c.color[k];
            }
            Some(match tabla {
                Some(t) => t.en(color[0]),
                None => espacio.a_rgb(&color[..n]),
            })
        });
    }
}

struct Malla<'a> {
    datos: &'a [u8],
    /// En bits.
    pos: usize,
    bits_de_marca: u32,
    bits_de_punto: u32,
    bits_de_color: u32,
    decode: Vec<f64>,
    componentes: usize,
    m: Matriz,
}

impl Malla<'_> {
    fn bits(&mut self, n: u32) -> Option<u64> {
        let fin = self.pos.checked_add(n as usize)?;
        if fin > self.datos.len().saturating_mul(8) {
            return None;
        }
        let v = (self.pos..fin).fold(0u64, |v, i| v << 1 | u64::from(self.datos[i / 8] >> (7 - i % 8) & 1));
        self.pos = fin;
        Some(v)
    }

    fn alinear(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    fn valor(&mut self, bits: u32, par: usize) -> Option<f64> {
        let v = self.bits(bits)? as f64 / ((1u64 << bits) - 1) as f64;
        let (a, b) = (*self.decode.get(2 * par)?, *self.decode.get(2 * par + 1)?);
        Some(a + v * (b - a))
    }

    fn punto(&mut self) -> Option<(f64, f64)> {
        let x = self.valor(self.bits_de_punto, 0)?;
        let y = self.valor(self.bits_de_punto, 1)?;
        Some(self.m.aplicar(x, y))
    }

    fn color(&mut self) -> Option<[f64; 8]> {
        let mut c = [0.0; 8];
        for (k, v) in c.iter_mut().enumerate().take(self.componentes) {
            *v = self.valor(self.bits_de_color, 2 + k)?;
        }
        Some(c)
    }

    fn vertice(&mut self) -> Option<Vertice> {
        let (x, y) = self.punto()?;
        let color = self.color()?;
        Some(Vertice { x, y, color })
    }

    fn triangulos(&mut self, p: &mut Pintor) {
        let mut ultimo: Option<[Vertice; 3]> = None;
        while p.pintados <= TRIANGULOS {
            let Some(marca) = self.bits(self.bits_de_marca) else { return };
            let Some(v) = self.vertice() else { return };
            self.alinear();
            let t = match (marca, ultimo) {
                (1, Some([_, b, c])) => [b, c, v],
                (2, Some([a, _, c])) => [a, c, v],
                _ => {
                    let mut t = [v; 3];
                    for h in &mut t[1..] {
                        if self.bits(self.bits_de_marca).is_none() {
                            return;
                        }
                        let Some(v) = self.vertice() else { return };
                        self.alinear();
                        *h = v;
                    }
                    t
                }
            };
            p.triangulo(t);
            ultimo = Some(t);
        }
    }

    fn rejilla(&mut self, p: &mut Pintor, por_fila: usize) {
        let mut anterior: Vec<Vertice> = Vec::new();
        while p.pintados <= TRIANGULOS {
            let mut fila = Vec::with_capacity(por_fila);
            for _ in 0..por_fila {
                let Some(v) = self.vertice() else { return };
                self.alinear();
                fila.push(v);
            }
            for i in 1..anterior.len().min(fila.len()) {
                p.triangulo([anterior[i - 1], anterior[i], fila[i - 1]]);
                p.triangulo([anterior[i], fila[i], fila[i - 1]]);
            }
            anterior = fila;
        }
    }

    /// Parches de Coons (12 puntos) o tensoriales (16). El borde se recorre como
    /// p00 p01 p02 p03 p13 p23 p33 p32 p31 p30 p20 p10.
    fn parches(&mut self, p: &mut Pintor, tensorial: bool) {
        let mut borde = [(0.0, 0.0); 12];
        let mut esquinas = [[0.0; 8]; 4];
        let mut hay = false;
        while p.pintados <= TRIANGULOS {
            let Some(marca) = self.bits(self.bits_de_marca) else { return };
            let marca = marca as usize & 3;
            let (desde, primer_color) = if marca == 0 {
                (0, 0)
            } else {
                if !hay {
                    return;
                }
                let (b, c) = (borde, esquinas);
                for k in 0..4 {
                    borde[k] = b[(3 * marca + k) % 12];
                }
                esquinas[0] = c[marca];
                esquinas[1] = c[(marca + 1) % 4];
                (4, 2)
            };
            for q in borde.iter_mut().skip(desde) {
                let Some(v) = self.punto() else { return };
                *q = v;
            }
            let mut interiores = [(0.0, 0.0); 4];
            if tensorial {
                // p11, p12, p22, p21.
                for q in &mut interiores {
                    let Some(v) = self.punto() else { return };
                    *q = v;
                }
            }
            for c in esquinas.iter_mut().skip(primer_color) {
                let Some(v) = self.color() else { return };
                *c = v;
            }
            self.alinear();
            hay = true;
            pintar_parche(p, &borde, tensorial.then_some(interiores), &esquinas);
        }
    }
}

fn pintar_parche(p: &mut Pintor, b: &[(f64, f64); 12], interiores: Option<[(f64, f64); 4]>, colores: &[[f64; 8]; 4]) {
    let mut q = [[(0.0, 0.0); 4]; 4];
    let lugares = [(0, 0), (0, 1), (0, 2), (0, 3), (1, 3), (2, 3), (3, 3), (3, 2), (3, 1), (3, 0), (2, 0), (1, 0)];
    for (&(i, j), &v) in lugares.iter().zip(b) {
        q[i][j] = v;
    }
    match interiores {
        Some([a, c, d, e]) => (q[1][1], q[1][2], q[2][2], q[2][1]) = (a, c, d, e),
        None => {
            // Los interiores de un parche de Coons (§8.7.4.5.8).
            let de = |q: &[[(f64, f64); 4]; 4], t: [(usize, usize, f64); 8]| {
                let (x, y) = t.iter().fold((0.0, 0.0), |s, &(i, j, k)| (s.0 + k * q[i][j].0, s.1 + k * q[i][j].1));
                (x / 9.0, y / 9.0)
            };
            let p11 = de(&q, [(0, 0, -4.0), (0, 1, 6.0), (1, 0, 6.0), (0, 3, -2.0), (3, 0, -2.0), (3, 1, 3.0), (1, 3, 3.0), (3, 3, -1.0)]);
            let p12 = de(&q, [(0, 3, -4.0), (0, 2, 6.0), (1, 3, 6.0), (0, 0, -2.0), (3, 3, -2.0), (3, 2, 3.0), (1, 0, 3.0), (3, 0, -1.0)]);
            let p21 = de(&q, [(3, 0, -4.0), (3, 1, 6.0), (2, 0, 6.0), (3, 3, -2.0), (0, 0, -2.0), (0, 1, 3.0), (2, 3, 3.0), (0, 3, -1.0)]);
            let p22 = de(&q, [(3, 3, -4.0), (3, 2, 6.0), (2, 3, 6.0), (3, 0, -2.0), (0, 3, -2.0), (0, 2, 3.0), (2, 0, 3.0), (0, 0, -1.0)]);
            (q[1][1], q[1][2], q[2][1], q[2][2]) = (p11, p12, p21, p22);
        }
    }
    let largo = b.iter().fold(0.0f64, |m, v| m.max(absoluto(v.0 - b[0].0) + absoluto(v.1 - b[0].1)));
    let n = ((largo / 12.0) as usize).clamp(2, 24);
    let bernstein = |t: f64| {
        let s = 1.0 - t;
        [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t]
    };
    // u va de la columna 0 a la 3 (primer índice), v a lo largo de la fila.
    let en = |iu: usize, iv: usize| {
        let (u, v) = (iu as f64 / n as f64, iv as f64 / n as f64);
        let (bu, bv) = (bernstein(u), bernstein(v));
        let mut punto = Vertice::default();
        for i in 0..4 {
            for j in 0..4 {
                punto.x += bu[i] * bv[j] * q[i][j].0;
                punto.y += bu[i] * bv[j] * q[i][j].1;
            }
        }
        // c00, c03, c33, c30.
        let pesos = [(1.0 - u) * (1.0 - v), (1.0 - u) * v, u * v, u * (1.0 - v)];
        for k in 0..8 {
            punto.color[k] = (0..4).map(|e| pesos[e] * colores[e][k]).sum();
        }
        punto
    };
    let mut anterior: Vec<Vertice> = (0..=n).map(|j| en(0, j)).collect();
    for i in 1..=n {
        let fila: Vec<Vertice> = (0..=n).map(|j| en(i, j)).collect();
        for j in 1..=n {
            p.triangulo([anterior[j - 1], anterior[j], fila[j - 1]]);
            p.triangulo([anterior[j], fila[j], fila[j - 1]]);
        }
        anterior = fila;
    }
}
