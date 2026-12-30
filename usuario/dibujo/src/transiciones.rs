//! Cambiar de una imagen a otra: lo que usan las transiciones de fondo.

use crate::efectos::{Imagen, color_entre};
use crate::entero::{coseno, seno};
use crate::{Lienzo, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direccion {
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
}

/// Los ángulos, en 65536 partes de vuelta con 0 hacia arriba; los puntos, en
/// milésimas de la zona.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transicion {
    Fundido,
    /// La nueva entra empujando hacia ese lado.
    Deslizar(Direccion),
    Barrido { angulo: i32 },
    /// Un barrido con el borde ondulado: cuántas crestas y su alto, en milésimas
    /// de la zona.
    Onda { angulo: i32, crestas: i32, alto: i32 },
    /// La nueva crece desde un punto.
    Crecer { x: i32, y: i32 },
    /// La vieja se encoge hacia un punto.
    Encoger { x: i32, y: i32 },
    Pixeles,
}

/// Cuánto del borde que avanza va fundido si no se dice otra cosa (Q16).
pub const SUAVE: i32 = 2048;

/// Pone en `zona` el paso `t` (0 a 65536) de `de` a `a`; las dos imágenes
/// tienen el tamaño de la zona. `suave`: cuánto del borde que avanza va fundido
/// (Q16).
pub fn mezclar_imagenes(
    l: &mut Lienzo<'_>,
    zona: Rect,
    de: &Imagen<'_>,
    a: &Imagen<'_>,
    t: u32,
    como: Transicion,
    suave: i32,
) {
    let (w, h) = (zona.ancho, zona.alto);
    if zona.vacio() || de.ancho < w || de.alto < h || a.ancho < w || a.alto < h {
        return;
    }
    let t = i64::from(t.min(65536));
    let suave = i64::from(suave.clamp(64, 65536));
    let visto = zona.cruzar(&l.recorte());
    // Centro y radio hasta la esquina más lejana, para crecer y encoger.
    let (cx, cy) = match como {
        Transicion::Crecer { x, y } | Transicion::Encoger { x, y } => {
            (i64::from(w) * i64::from(x) / 1000, i64::from(h) * i64::from(y) / 1000)
        }
        _ => (0, 0),
    };
    let lejos = {
        let (mx, my) = (cx.abs().max((i64::from(w) - cx).abs()), cy.abs().max((i64::from(h) - cy).abs()));
        ((mx * mx + my * my) as u64).isqrt().max(1) as i64 + 1
    };
    for y in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        let v = y - zona.y;
        let (vieja, nueva) = (de.renglon(v), a.renglon(v));
        for (i, p) in p.iter_mut().enumerate() {
            let u = x0 - zona.x + i as i32;
            let (j, k) = (u as usize, v as usize);
            // Cuánto de la nueva (0 a 65536) si el borde va por `avance` y el
            // píxel está en `pos`.
            let hasta = |pos: i64, avance: i64| ((avance * (65536 + suave) / 65536 - pos) * 65536 / suave).clamp(0, 65536);
            let radio = || {
                let (dx, dy) = (i64::from(u) - cx, v as i64 - cy);
                ((((dx * dx + dy * dy) as u64) << 16).isqrt() as i64 * 256) / lejos
            };
            let parte = match como {
                Transicion::Fundido => t,
                Transicion::Deslizar(d) => {
                    let largo = match d {
                        Direccion::Izquierda | Direccion::Derecha => w,
                        _ => h,
                    };
                    let c = ((i64::from(largo) * t) >> 16) as i32;
                    let (n, m) = (k as i32, j as i32);
                    *p = match d {
                        Direccion::Izquierda if m + c < w => vieja[(m + c) as usize],
                        Direccion::Izquierda => nueva[(m + c - w) as usize],
                        Direccion::Derecha if m >= c => vieja[(m - c) as usize],
                        Direccion::Derecha => nueva[(w - c + m) as usize],
                        Direccion::Arriba if n + c < h => de.renglon(n + c)[j],
                        Direccion::Arriba => a.renglon(n + c - h)[j],
                        Direccion::Abajo if n >= c => de.renglon(n - c)[j],
                        Direccion::Abajo => a.renglon(h - c + n)[j],
                    };
                    continue;
                }
                Transicion::Barrido { angulo } | Transicion::Onda { angulo, .. } => {
                    let (s, c) = (i64::from(seno(angulo)), i64::from(coseno(angulo)));
                    let largo = (i64::from(w) * s.abs() + i64::from(h) * c.abs()).max(65536);
                    let dx = i64::from(2 * u + 1 - w);
                    let dy = i64::from(2 * v + 1 - h);
                    let mut pos = ((dx * s - dy * c) << 15) / largo + 32768;
                    let mut avance = t;
                    if let Transicion::Onda { crestas, alto, .. } = como {
                        // Las crestas van a lo largo del borde y no pasan de la zona.
                        let a_lo_largo = ((dx * c + dy * s) << 15) / largo;
                        let alto = i64::from(alto.clamp(0, 500)) * 65536 / 1000;
                        pos += (i64::from(seno((a_lo_largo * i64::from(crestas.clamp(1, 64))) as i32)) * alto) >> 16;
                        avance = t * (65536 + 2 * alto) / 65536 - alto;
                    }
                    hasta(pos, avance)
                }
                Transicion::Crecer { .. } => hasta(radio(), t),
                Transicion::Encoger { .. } => 65536 - hasta(radio(), 65536 - t),
                Transicion::Pixeles => {
                    // El bloque crece hasta la mitad y se vuelve a achicar.
                    let cerca = 65536 - (2 * t - 65536).abs();
                    let bloque = 1 + ((cerca * i64::from((w.max(h) / 20).max(1))) >> 16) as i32;
                    let bx = (u / bloque * bloque + bloque / 2).min(w - 1) as usize;
                    let by = (v / bloque * bloque + bloque / 2).min(h - 1);
                    *p = if t < 32768 { de.renglon(by)[bx] } else { a.renglon(by)[bx] };
                    continue;
                }
            };
            *p = match parte {
                0 => vieja[j],
                65536.. => nueva[j],
                m => color_entre(vieja[j], nueva[j], (m >> 8) as u32),
            };
        }
    }
}
