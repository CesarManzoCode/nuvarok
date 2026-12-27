//! De la imagen en grises al esqueleto de las crestas: se separa el dedo del
//! fondo, se estima la orientación por bloques, se binariza siguiendo la cresta y
//! se adelgaza a un píxel.

use alloc::vec;
use alloc::vec::Vec;

use crate::angulo::{arco, coseno, seno};

/// Lado de un bloque, en píxeles.
pub const BLOQUE: usize = 12;
/// Lado máximo que se procesa: más es un error de quien arma la imagen.
pub const LADO_MAXIMO: usize = 1024;

/// Una imagen en grises; las crestas son oscuras.
#[derive(Clone, Debug, Default)]
pub struct Imagen {
    pub ancho: usize,
    pub alto: usize,
    pub pixeles: Vec<u8>,
}

impl Imagen {
    pub fn nueva(ancho: usize, alto: usize, mut pixeles: Vec<u8>) -> Imagen {
        pixeles.resize(ancho.saturating_mul(alto), 255);
        Imagen { ancho, alto, pixeles }
    }

    pub fn invertir(&mut self) {
        for p in &mut self.pixeles {
            *p = 255 - *p;
        }
    }

    /// Al doble de tamaño, con interpolación: para lectores de menos de 500 ppp.
    pub fn ampliar(&self) -> Imagen {
        let (a, l) = (self.ancho * 2, self.alto * 2);
        let ver = |x: usize, y: usize| u32::from(self.pixeles[y.min(self.alto - 1) * self.ancho + x.min(self.ancho - 1)]);
        let mut v = Vec::with_capacity(a * l);
        for y in 0..l {
            for x in 0..a {
                let (x0, y0) = (x / 2, y / 2);
                let (x1, y1) = (x0 + x % 2, y0 + y % 2);
                v.push(((ver(x0, y0) + ver(x1, y0) + ver(x0, y1) + ver(x1, y1)) / 4) as u8);
            }
        }
        Imagen { ancho: a, alto: l, pixeles: v }
    }
}

/// El esqueleto y lo que se sabe de cada bloque.
pub struct Procesada {
    pub ancho: usize,
    pub alto: usize,
    /// `true` donde hay cresta (un píxel de grosor).
    pub cresta: Vec<bool>,
    /// Dirección de la cresta por bloque (0..128, sin sentido).
    pub orientacion: Vec<u8>,
    /// Bloques con dedo.
    pub dedo: Vec<bool>,
    pub bloques_x: usize,
}

impl Procesada {
    pub fn en_dedo(&self, x: usize, y: usize) -> bool {
        self.dedo.get((y / BLOQUE) * self.bloques_x + x / BLOQUE).copied().unwrap_or(false)
    }
}

/// `None` si casi no hay dedo.
pub fn procesar(im: &Imagen) -> Option<Procesada> {
    let (a, l) = (im.ancho, im.alto);
    if a < 2 * BLOQUE || l < 2 * BLOQUE || a > LADO_MAXIMO || l > LADO_MAXIMO || im.pixeles.len() < a * l {
        return None;
    }
    let (bx, by) = (a.div_ceil(BLOQUE), l.div_ceil(BLOQUE));
    let px = |x: isize, y: isize| {
        i64::from(im.pixeles[(y.clamp(0, l as isize - 1) as usize) * a + x.clamp(0, a as isize - 1) as usize])
    };
    // Media y varianza de cada bloque: el fondo es plano.
    let mut media = vec![0i64; bx * by];
    let mut varianza = vec![0i64; bx * by];
    let mut doble = vec![(0i64, 0i64); bx * by];
    for j in 0..by {
        for i in 0..bx {
            let (mut s, mut s2, mut n) = (0i64, 0i64, 0i64);
            let (mut vx, mut vy) = (0i64, 0i64);
            for y in j * BLOQUE..((j + 1) * BLOQUE).min(l) {
                for x in i * BLOQUE..((i + 1) * BLOQUE).min(a) {
                    let (xi, yi) = (x as isize, y as isize);
                    let p = px(xi, yi);
                    s += p;
                    s2 += p * p;
                    n += 1;
                    let gx = px(xi + 1, yi - 1) + 2 * px(xi + 1, yi) + px(xi + 1, yi + 1)
                        - px(xi - 1, yi - 1)
                        - 2 * px(xi - 1, yi)
                        - px(xi - 1, yi + 1);
                    let gy = px(xi - 1, yi + 1) + 2 * px(xi, yi + 1) + px(xi + 1, yi + 1)
                        - px(xi - 1, yi - 1)
                        - 2 * px(xi, yi - 1)
                        - px(xi + 1, yi - 1);
                    vx += 2 * gx * gy;
                    vy += gx * gx - gy * gy;
                }
            }
            let k = j * bx + i;
            media[k] = s / n.max(1);
            varianza[k] = (s2 / n.max(1)) - media[k] * media[k];
            doble[k] = (vy, vx);
        }
    }
    let mayor = varianza.iter().copied().max().unwrap_or(0);
    let umbral = (mayor / 8).max(60);
    let dedo: Vec<bool> = varianza.iter().map(|v| *v > umbral).collect();
    if dedo.iter().filter(|d| **d).count() < 6 {
        return None;
    }
    // La orientación se suaviza con los vecinos sobre el ángulo doble.
    let mut orientacion = vec![0u8; bx * by];
    for j in 0..by {
        for i in 0..bx {
            let (mut c, mut s) = (0i64, 0i64);
            for y in j.saturating_sub(1)..(j + 2).min(by) {
                for x in i.saturating_sub(1)..(i + 2).min(bx) {
                    if dedo[y * bx + x] {
                        c += doble[y * bx + x].0;
                        s += doble[y * bx + x].1;
                    }
                }
            }
            // El gradiente es perpendicular a la cresta.
            orientacion[j * bx + i] = (arco(s, c) / 2).wrapping_add(64) % 128;
        }
    }
    // Cresta: más oscuro a lo largo de su dirección que la media del entorno.
    let mut bin = vec![false; a * l];
    for y in 0..l {
        for x in 0..a {
            let k = (y / BLOQUE) * bx + x / BLOQUE;
            if !dedo[k] {
                continue;
            }
            let o = orientacion[k];
            let (c, s) = (coseno(o) as isize, seno(o) as isize);
            let (xi, yi) = (x as isize, y as isize);
            let (mut a_lo_largo, mut n) = (0i64, 0i64);
            for t in -3isize..=3 {
                a_lo_largo += px(xi + (t * c) / 256, yi + (t * s) / 256);
                n += 1;
            }
            // Perpendicular, un período de cresta (unos 9 píxeles a 500 ppp).
            let (mut a_traves, mut m) = (0i64, 0i64);
            for u in -5isize..=5 {
                for t in [-2isize, 0, 2] {
                    a_traves += px(xi + (t * c - u * s) / 256, yi + (t * s + u * c) / 256);
                    m += 1;
                }
            }
            bin[y * a + x] = a_lo_largo * m < a_traves * n;
        }
    }
    adelgazar(&mut bin, a, l);
    Some(Procesada { ancho: a, alto: l, cresta: bin, orientacion, dedo, bloques_x: bx })
}

/// Los ocho vecinos en orden circular desde el norte; fuera de la imagen, fondo.
pub fn vecinos(b: &[bool], a: usize, l: usize, x: usize, y: usize) -> [bool; 8] {
    const D: [(isize, isize); 8] = [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];
    D.map(|(dx, dy)| {
        let (nx, ny) = (x as isize + dx, y as isize + dy);
        nx >= 0 && ny >= 0 && (nx as usize) < a && (ny as usize) < l && b[ny as usize * a + nx as usize]
    })
}

/// Adelgazamiento de Zhang y Suen (1984).
fn adelgazar(b: &mut [bool], a: usize, l: usize) {
    let mut borrar = Vec::new();
    for _ in 0..64 {
        let mut cambio = false;
        for paso in 0..2 {
            borrar.clear();
            for y in 0..l {
                for x in 0..a {
                    if !b[y * a + x] {
                        continue;
                    }
                    let v = vecinos(b, a, l, x, y);
                    let n = v.iter().filter(|p| **p).count();
                    let cruces = (0..8).filter(|&i| !v[i] && v[(i + 1) % 8]).count();
                    if !(2..=6).contains(&n) || cruces != 1 {
                        continue;
                    }
                    let [p2, _, p4, _, p6, _, p8, _] = v;
                    let quitar = if paso == 0 {
                        !(p2 && p4 && p6) && !(p4 && p6 && p8)
                    } else {
                        !(p2 && p4 && p8) && !(p2 && p6 && p8)
                    };
                    if quitar {
                        borrar.push(y * a + x);
                    }
                }
            }
            cambio |= !borrar.is_empty();
            for &i in &borrar {
                b[i] = false;
            }
        }
        if !cambio {
            break;
        }
    }
}
