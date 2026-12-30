//! Degradados lineales, radiales y cónicos de varios colores, preparados en
//! una tabla, y la tinta con la que se rellenan formas, bordes y máscaras.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::filtros::Filtro;
use crate::efectos::{Imagen, color_entre};
use crate::entero::{arcotangente, coseno, seno};
use crate::{Lienzo, Rect, mezclar, mezclar_renglon, opaco, tenir_renglon};

/// La forma del degradado. Los ángulos, en 65536 partes de vuelta, con 0 hacia
/// arriba y en el sentido del reloj. El centro, en milésimas de la caja.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Lineal { angulo: i32 },
    Radial { x: i32, y: i32 },
    Conico { angulo: i32, x: i32, y: i32 },
}

/// Matriz de tramado: sin ella un degradado oscuro se ve a franjas.
const TRAMADO: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Los que se calculan de una vez.
const JUNTOS: usize = 128;

#[derive(Debug)]
pub struct Degradado {
    pub tipo: Tipo,
    /// 257 colores: los cuatro canales en 8.8, en carriles de 16 bits.
    tabla: Box<[u64]>,
    opaco: bool,
}

impl Degradado {
    /// `paradas`: (posición de 0 a 65536, color), en orden de posición.
    pub fn nuevo(tipo: Tipo, paradas: &[(u32, u32)]) -> Degradado {
        let mut tabla = Vec::with_capacity(257);
        let mut k = 0;
        for i in 0..=256u32 {
            let t = i * 256;
            while k + 1 < paradas.len() && paradas[k + 1].0 <= t {
                k += 1;
            }
            let (p0, c0) = paradas.get(k).copied().unwrap_or((0, 0));
            let (p1, c1) = paradas.get(k + 1).copied().unwrap_or((p0, c0));
            let f = if t <= p0 || p1 <= p0 { 0 } else { (u64::from(t - p0) * 256 / u64::from(p1 - p0)).min(256) as u32 };
            let mut canales = 0u64;
            for s in 0..4 {
                let (a, b) = (c0 >> (8 * s) & 0xff, c1 >> (8 * s) & 0xff);
                canales |= u64::from(a * (256 - f) + b * f) << (16 * s);
            }
            tabla.push(canales);
        }
        let opaco = paradas.iter().all(|p| p.1 >> 24 == 255) && !paradas.is_empty();
        Degradado { tipo, tabla: tabla.into_boxed_slice(), opaco }
    }

    /// Sus 257 colores, de principio a fin: azul, verde, rojo y alfa en 8.8.
    pub fn tabla(&self) -> &[u64] {
        &self.tabla
    }

    #[inline(always)]
    fn color(&self, t: i64, x: i32, y: i32) -> u32 {
        let umbral = TRAMADO[(y & 3) as usize][(x & 3) as usize] * 16;
        // 255 × 256 y el umbral caben en un carril.
        let v = self.tabla[(t.clamp(0, 65536) >> 8) as usize] + u64::from(umbral) * 0x0001_0001_0001_0001;
        (v >> 8 & 0xff | v >> 16 & 0xff00 | v >> 24 & 0x00ff_0000 | v >> 32 & 0xff00_0000) as u32
    }

    /// Llama a `pone` con el color de cada píxel de `p`, que empieza en `(x, y)`,
    /// para un degradado repartido en `caja` y girado `giro`.
    fn recorrer(&self, p: &mut [u32], x: i32, y: i32, caja: Rect, giro: i32, mut pone: impl FnMut(&mut u32, u32)) {
        let (ancho, alto) = (i64::from(caja.ancho.max(1)), i64::from(caja.alto.max(1)));
        // En medios píxeles respecto del centro de la caja.
        let medio = |v: i32, origen: i32| i64::from(2 * (v - origen) + 1);
        match self.tipo {
            Tipo::Lineal { angulo } => {
                let a = angulo.wrapping_add(giro);
                let (s, c) = (i64::from(seno(a)), i64::from(coseno(a)));
                let largo = (ancho * s.abs() + alto * c.abs()).max(65536);
                let dx = medio(x, caja.x) - ancho;
                let dy = medio(y, caja.y) - alto;
                // (dx·s − dy·c) / 2 / largo + 1/2, en Q16.
                // Se lleva en Q32 para dividir una vez por renglón.
                let mut t = ((dx * s - dy * c) << 31) / largo;
                let paso = (s << 32) / largo;
                for (i, p) in p.iter_mut().enumerate() {
                    pone(p, self.color((t >> 16) + 32768, x + i as i32, y));
                    t += paso;
                }
            }
            Tipo::Radial { x: cx, y: cy } => {
                let (cx, cy) = (ancho * i64::from(cx) / 500, alto * i64::from(cy) / 500);
                // Hasta la esquina más lejana.
                let (mx, my) = (cx.abs().max((2 * ancho - cx).abs()), cy.abs().max((2 * alto - cy).abs()));
                let radio = ((mx * mx + my * my) as u64).isqrt().max(1);
                let dy = medio(y, caja.y) - cy;
                for (i, p) in p.iter_mut().enumerate() {
                    let dx = medio(x + i as i32, caja.x) - cx;
                    let d = (((dx * dx + dy * dy) as u64) << 8).isqrt();
                    pone(p, self.color(((d << 12) / radio) as i64, x + i as i32, y));
                }
            }
            Tipo::Conico { angulo, x: cx, y: cy } => {
                let (cx, cy) = (ancho * i64::from(cx) / 500, alto * i64::from(cy) / 500);
                let dy = medio(y, caja.y) - cy;
                let inicio = angulo.wrapping_add(giro);
                for (i, p) in p.iter_mut().enumerate() {
                    let dx = medio(x + i as i32, caja.x) - cx;
                    // Desde arriba y en el sentido del reloj.
                    let t = arcotangente(dx as i32, -dy as i32).wrapping_sub(inicio) & 0xffff;
                    pone(p, self.color(i64::from(t), x + i as i32, y));
                }
            }
        }
    }
}

/// Con qué se pinta.
#[derive(Clone, Copy)]
pub enum Tinta<'a> {
    Color(u32),
    Degradado { degradado: &'a Degradado, caja: Rect, giro: i32 },
    /// Una imagen con su esquina en `(x, y)`; `repetir` la extiende en mosaico.
    Imagen { imagen: Imagen<'a>, x: i32, y: i32, repetir: bool },
    /// De una a otra: `t` de 0 a 256.
    Mezcla { de: &'a Tinta<'a>, a: &'a Tinta<'a>, t: u32 },
    Filtrada { de: &'a Tinta<'a>, filtro: Filtro },
}

fn poner(p: &mut u32, color: u32, cobertura: u32) {
    *p = mezclar(*p, color, cobertura);
}

impl Tinta<'_> {
    /// El color que toca en `(x, y)`.
    pub fn en(&self, x: i32, y: i32) -> u32 {
        let mut uno = [0];
        self.colores(&mut uno, x, y);
        uno[0]
    }

    /// Los colores de un renglón que empieza en `(x, y)`.
    pub fn colores(&self, sale: &mut [u32], x: i32, y: i32) {
        match *self {
            Tinta::Color(c) => sale.fill(c),
            Tinta::Degradado { degradado, caja, giro } => degradado.recorrer(sale, x, y, caja, giro, |p, c| *p = c),
            Tinta::Imagen { imagen, x: ix, y: iy, repetir } => {
                let mut v = y - iy;
                if repetir && imagen.ancho > 0 && imagen.alto > 0 {
                    v = v.rem_euclid(imagen.alto);
                }
                if v < 0 || v >= imagen.alto || imagen.ancho <= 0 {
                    return sale.fill(0);
                }
                let fila = imagen.renglon(v);
                for (i, p) in sale.iter_mut().enumerate() {
                    let u = x - ix + i as i32;
                    let u = if repetir { u.rem_euclid(imagen.ancho) } else { u };
                    *p = if u < 0 || u >= imagen.ancho { 0 } else { fila[u as usize] };
                }
            }
            Tinta::Mezcla { de, a, t } => {
                let mut otros = [0; JUNTOS];
                for (k, sale) in sale.chunks_mut(JUNTOS).enumerate() {
                    let x = x + (k * JUNTOS) as i32;
                    let otros = &mut otros[..sale.len()];
                    de.colores(sale, x, y);
                    a.colores(otros, x, y);
                    sale.iter_mut().zip(otros).for_each(|(p, o)| *p = color_entre(*p, *o, t));
                }
            }
            Tinta::Filtrada { de, filtro } => {
                de.colores(sale, x, y);
                sale.iter_mut().for_each(|p| *p = filtro.color(*p));
            }
        }
    }

    /// Pinta `p`, que empieza en `(x, y)`, con `cobertura` (0 a 255).
    pub fn tramo(&self, p: &mut [u32], x: i32, y: i32, cobertura: u32) {
        if cobertura == 0 || p.is_empty() {
            return;
        }
        match *self {
            Tinta::Color(c) => {
                if cobertura >= 255 && c >> 24 == 255 {
                    p.fill(c);
                } else if p.len() >= 8 && opaco(p) {
                    tenir_renglon(p, c, cobertura.min(255));
                } else {
                    p.iter_mut().for_each(|p| poner(p, c, cobertura));
                }
            }
            Tinta::Degradado { degradado, caja, giro } => {
                if degradado.opaco && cobertura >= 255 {
                    degradado.recorrer(p, x, y, caja, giro, |p, c| *p = c);
                } else {
                    degradado.recorrer(p, x, y, caja, giro, |p, c| poner(p, c, cobertura));
                }
            }
            Tinta::Imagen { .. } | Tinta::Mezcla { .. } | Tinta::Filtrada { .. } => {
                let mut colores = [0; JUNTOS];
                for (k, p) in p.chunks_mut(JUNTOS).enumerate() {
                    let colores = &mut colores[..p.len()];
                    self.colores(colores, x + (k * JUNTOS) as i32, y);
                    if p.len() >= 8 && opaco(p) {
                        mezclar_renglon(p, colores, cobertura.min(255));
                    } else {
                        p.iter_mut().zip(colores).for_each(|(p, c)| poner(p, *c, cobertura));
                    }
                }
            }
        }
    }
}

/// Pone `tinta` en `p`, que empieza en `(x, y)`, a través de `mascara`.
pub(crate) fn tapado(p: &mut [u32], mascara: &[u8], tinta: &Tinta<'_>, x: i32, y: i32, cobertura: u32) {
    let mut colores = [0; JUNTOS];
    for (k, (p, m)) in p.chunks_mut(JUNTOS).zip(mascara.chunks(JUNTOS)).enumerate() {
        // Solo entre el primero y el último que se ven.
        let Some(a) = m.iter().position(|&m| m != 0) else { continue };
        let b = m.iter().rposition(|&m| m != 0).unwrap_or(a) + 1;
        let colores = &mut colores[a..b];
        tinta.colores(colores, x + (k * JUNTOS + a) as i32, y);
        for ((p, c), &m) in p[a..b].iter_mut().zip(colores).zip(&m[a..b]) {
            if m != 0 {
                poner(p, *c, u32::from(m) * cobertura.min(255) / 255);
            }
        }
    }
}

impl Lienzo<'_> {
    /// Pinta con `tinta` a través de una máscara de `ancho`×`alto` con su
    /// esquina en `(x, y)`: texto y sombras de texto.
    pub fn mascara(&mut self, x: i32, y: i32, mascara: &[u8], ancho: usize, tinta: &Tinta<'_>, cobertura: u32) {
        if ancho == 0 {
            return;
        }
        let alto = (mascara.len() / ancho) as i32;
        let visto = Rect::nuevo(x, y, ancho as i32, alto).cruzar(&self.recorte());
        for fila in visto.y..visto.abajo() {
            let Some((x0, p)) = self.renglon(fila, visto.x, visto.ancho) else { continue };
            let desde = (fila - y) as usize * ancho + (x0 - x) as usize;
            let n = p.len();
            tapado(p, &mascara[desde..desde + n], tinta, x0, fila, cobertura);
        }
    }
}
