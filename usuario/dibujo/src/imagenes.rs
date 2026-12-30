//! Copiar una imagen con escala, giro libre, opacidad y recorte redondo, con
//! filtro bilineal.

use alloc::vec::Vec;

use crate::efectos::{Imagen, color_entre};
use crate::entero::{coseno, seno};
use crate::formas::Forma;
use crate::sse::{mezclar_renglon, opaco};
use crate::{Lienzo, Rect, mezclar};

/// El color de la imagen en `(u, v)` (Q16, en píxeles de ella), mezclando los
/// cuatro vecinos con su peso por alfa. Fuera repite el borde.
pub fn muestra(imagen: &Imagen<'_>, u: i64, v: i64) -> u32 {
    if imagen.ancho <= 0 || imagen.alto <= 0 {
        return 0;
    }
    let (u, v) = (u - 32768, v - 32768);
    let (x, y) = ((u >> 16) as i32, (v >> 16) as i32);
    let (fx, fy) = ((u >> 8 & 0xff) as u32, (v >> 8 & 0xff) as u32);
    let col = |x: i32| x.clamp(0, imagen.ancho - 1) as usize;
    let fil = |y: i32| imagen.renglon(y.clamp(0, imagen.alto - 1));
    let (a, b) = (fil(y), fil(y + 1));
    let p = [a[col(x)], a[col(x + 1)], b[col(x)], b[col(x + 1)]];
    // Con el mismo alfa los cuatro pesan lo que su sitio.
    if (p[0] ^ p[1] | p[0] ^ p[2] | p[0] ^ p[3]) >> 24 == 0 {
        return color_entre(color_entre(p[0], p[1], fx), color_entre(p[2], p[3], fx), fy);
    }
    let w = [(256 - fx) * (256 - fy), fx * (256 - fy), (256 - fx) * fy, fx * fy];
    let canal = |s: u32, pesos: &[u32; 4], total: u32| {
        // 255 × 65536 por punto y los cuatro pesos suman 65536: cabe.
        (0..4).map(|k| (p[k] >> s & 0xff) * pesos[k]).sum::<u32>() / total
    };
    let mut pesos = [0; 4];
    for k in 0..4 {
        pesos[k] = w[k] * (p[k] >> 24) / 255;
    }
    let total: u32 = pesos.iter().sum();
    if total == 0 {
        return 0;
    }
    let alfa = canal(24, &w, 65536);
    alfa << 24 | canal(16, &pesos, total) << 16 | canal(8, &pesos, total) << 8 | canal(0, &pesos, total)
}

/// Los cuatro canales de `p` en carriles de 16 bits.
#[inline(always)]
fn abrir(p: u32) -> u64 {
    let p = u64::from(p);
    (p | p << 24) & 0x00ff_00ff_00ff_00ff
}

#[inline(always)]
fn cerrar(p: u64) -> u32 {
    (p | p >> 24) as u32
}

/// `color_entre` con los canales ya en carriles (`t` de 0 a 255).
#[inline(always)]
fn entre_abiertos(a: u64, b: u64, t: u64) -> u64 {
    (a * (256 - t) + b * t) >> 8 & 0x00ff_00ff_00ff_00ff
}

/// Lo mismo que `muestra` cuando los cuatro vecinos están dentro y tienen el mismo
/// alfa; si no, `None`.
#[inline(always)]
fn muestra_de_dentro(imagen: &Imagen<'_>, u: i64, v: i64) -> Option<u32> {
    let (u, v) = (u - 32768, v - 32768);
    if u < 0 || v < 0 || u >> 16 >= i64::from(imagen.ancho - 1) || v >> 16 >= i64::from(imagen.alto - 1) {
        return None;
    }
    let ([a, b], [c, d]) = imagen.cuatro((u >> 16) as usize, (v >> 16) as usize)?;
    if (a ^ b | a ^ c | a ^ d) >> 24 != 0 {
        return None;
    }
    let (fx, fy) = ((u >> 8 & 0xff) as u64, (v >> 8 & 0xff) as u64);
    let arriba = entre_abiertos(abrir(a), abrir(b), fx);
    let abajo = entre_abiertos(abrir(c), abrir(d), fx);
    Some(cerrar(entre_abiertos(arriba, abajo, fy)))
}

/// Lo que ocupa `destino` girado `giro` alrededor de su centro.
pub fn alcance(destino: Rect, giro: i32) -> Rect {
    if giro & 0xffff == 0 {
        return destino;
    }
    let (s, c) = (i64::from(seno(giro)).abs(), i64::from(coseno(giro)).abs());
    let (w, h) = (i64::from(destino.ancho), i64::from(destino.alto));
    let (gw, gh) = (((w * c + h * s) >> 16) as i32 + 2, ((w * s + h * c) >> 16) as i32 + 2);
    Rect::nuevo(destino.x + (destino.ancho - gw) / 2, destino.y + (destino.alto - gh) / 2, gw, gh)
}

/// `origen` estirada a `destino` y girada `giro` (65536 partes de vuelta, en el
/// sentido del reloj) alrededor de su centro, con `opacidad` (0 a 255) y
/// recortada a `recorte`.
pub fn copiar(
    l: &mut Lienzo<'_>,
    destino: Rect,
    origen: &Imagen<'_>,
    giro: i32,
    opacidad: u32,
    recorte: Option<&Forma>,
) {
    if destino.vacio() || origen.ancho <= 0 || origen.alto <= 0 || opacidad == 0 {
        return;
    }
    if giro & 0xffff == 0 {
        if (destino.ancho, destino.alto) == (origen.ancho, origen.alto) && recorte.is_none() {
            return l.imagen(destino.x, destino.y, origen, opacidad);
        }
        return estirar(l, destino, origen, opacidad, recorte);
    }
    let (w, h) = (i64::from(destino.ancho), i64::from(destino.alto));
    let (ow, oh) = (i64::from(origen.ancho), i64::from(origen.alto));
    let (s, c) = (i64::from(seno(giro)), i64::from(coseno(giro)));
    let visto = alcance(destino, giro).cruzar(&l.recorte());
    for y in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        // Medios píxeles respecto del centro.
        let dy = i64::from(2 * (y - destino.y) + 1) - h;
        let mut dx = i64::from(2 * (x0 - destino.x) + 1) - w;
        for (i, p) in p.iter_mut().enumerate() {
            // Deshacer el giro: queda en medios píxeles Q16 desde la esquina.
            let u = dx * c + dy * s + (w << 16);
            let v = dy * c - dx * s + (h << 16);
            dx += 2;
            // Cuánto del píxel cae dentro, en cada eje.
            let dentro = |t: i64, largo: i64| ((t / 2 + 32768).min((largo << 16) - t / 2 + 32768)).clamp(0, 65536);
            let mut cobertura = ((dentro(u, w) * dentro(v, h)) >> 24).min(255) as u32;
            if cobertura == 0 {
                continue;
            }
            if let Some(forma) = recorte {
                cobertura = cobertura * forma.cobertura(x0 + i as i32, y) / 255;
            }
            let color = muestra(origen, u * ow / (2 * w), v * oh / (2 * h));
            *p = mezclar(*p, color, cobertura * opacidad.min(255) / 255);
        }
    }
}

/// `copiar` sin giro: lo de cada renglón se calcula una vez.
fn estirar(l: &mut Lienzo<'_>, destino: Rect, origen: &Imagen<'_>, opacidad: u32, recorte: Option<&Forma>) {
    let visto = destino.cruzar(&l.recorte());
    let paso_x = (i64::from(origen.ancho) << 32) / i64::from(destino.ancho);
    let paso_y = (i64::from(origen.alto) << 32) / i64::from(destino.alto);
    for y in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        let v = (i64::from(y - destino.y) * paso_y + paso_y / 2) >> 16;
        let mut u = i64::from(x0 - destino.x) * paso_x + paso_x / 2;
        for (i, p) in p.iter_mut().enumerate() {
            let cobertura = recorte.map_or(255, |f| f.cobertura(x0 + i as i32, y));
            if cobertura != 0 {
                let color = muestra_de_dentro(origen, u >> 16, v).unwrap_or_else(|| muestra(origen, u >> 16, v));
                *p = mezclar(*p, color, cobertura * opacidad.min(255) / 255);
            }
            u += paso_x;
        }
    }
}

/// Puntos corridos desde los que una malla se copia por tramos.
const DEPRISA: i32 = 3;
/// Puntos seguidos que se corren lo mismo.
const TRAMO: usize = 16;

/// Un punto de la malla: cuánto se corrió de su sitio, en dieciseisavos de píxel.
pub type Corrido = (i32, i32);

/// `origen` en `destino`, deformada por una `malla` de `(lados + 1)²` puntos
/// repartidos por igual, de izquierda a derecha y de arriba abajo.
pub fn copiar_deformada(
    l: &mut Lienzo<'_>,
    destino: Rect,
    origen: &Imagen<'_>,
    malla: &[Corrido],
    lados: usize,
    opacidad: u32,
) {
    let fila = lados + 1;
    if destino.vacio() || lados == 0 || malla.len() < fila * fila || origen.ancho <= 0 || origen.alto <= 0 {
        return;
    }
    let holgura = malla.iter().fold(0, |a, m| m.0.abs().max(m.1.abs()).max(a)) / 16 + 1;
    let visto = destino.encoger(-holgura).cruzar(&l.recorte());
    let (w, h) = (i64::from(destino.ancho), i64::from(destino.alto));
    let (ow, oh) = (i64::from(origen.ancho), i64::from(origen.alto));
    let n = lados as i64;
    // Celda y fracción (Q8) de una posición dentro de un largo.
    let situar = |v: i64, largo: i64| {
        let p = (v * n * 256 / largo).clamp(0, n * 256 - 1);
        ((p >> 8) as usize, p & 0xff)
    };
    // La celda de cada columna y su fracción, y lo corrido en los nudos del renglón.
    let columnas: Vec<(usize, i64)> = (visto.x..visto.derecha()).map(|x| situar(i64::from(x - destino.x), w)).collect();
    let mut nudos = alloc::vec![(0i64, 0i64); fila];
    let igual = (w, h) == (ow, oh);
    // Moviéndose rápido no se distinguen las fracciones de punto: por tramos, de una vez.
    let deprisa = igual && holgura > DEPRISA;
    for y in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        let v = i64::from(y - destino.y);
        let (fy, ty) = situar(v, h);
        for (c, n) in nudos.iter_mut().enumerate() {
            let (a, b) = (malla[fy * fila + c], malla[(fy + 1) * fila + c]);
            let entre = |a: i32, b: i32| i64::from(a) * (256 - ty) + i64::from(b) * ty;
            *n = (entre(a.0, b.0), entre(a.1, b.1));
        }
        if deprisa {
            for (k, p) in p.chunks_mut(TRAMO).enumerate() {
                let desde = k * TRAMO;
                let (fx, tx) = columnas[desde + p.len() / 2];
                let (a, b) = (nudos[fx], nudos[fx + 1]);
                // De dieciseisavos por 2^16 a puntos enteros.
                let corrido = |a: i64, b: i64| (a * (256 - tx) + b * tx + (1 << 19)) >> 20;
                let fila = v - corrido(a.1, b.1);
                let u = i64::from(x0 - destino.x) + desde as i64 - corrido(a.0, b.0);
                if fila < 0 || fila >= oh {
                    continue;
                }
                let (antes, sigue) = ((-u).clamp(0, p.len() as i64) as usize, (ow - u).clamp(0, p.len() as i64) as usize);
                if sigue <= antes {
                    continue;
                }
                let i = (u + antes as i64) as usize;
                let (p, o) = (&mut p[antes..sigue], &origen.renglon(fila as i32)[i..i + sigue - antes]);
                if opaco(p) {
                    mezclar_renglon(p, o, opacidad.min(255));
                } else {
                    p.iter_mut().zip(o).for_each(|(p, o)| *p = mezclar(*p, *o, opacidad.min(255)));
                }
            }
            continue;
        }
        let (de_u, de_v) = (i64::from(x0 - destino.x), (v << 16) + 32768);
        for (i, (p, &(fx, tx))) in p.iter_mut().zip(&columnas).enumerate() {
            let (a, b) = (nudos[fx], nudos[fx + 1]);
            // De dónde vino este píxel: de dieciseisavos por 2^16 a Q16.
            let su = ((de_u + i as i64) << 16) + 32768 - ((a.0 * (256 - tx) + b.0 * tx) >> 4);
            let sv = de_v - ((a.1 * (256 - tx) + b.1 * tx) >> 4);
            // Casi todo cae dentro: entero y sin mirar las orillas.
            if igual && let Some(color) = muestra_de_dentro(origen, su, sv) {
                *p = mezclar(*p, color, opacidad.min(255));
                continue;
            }
            let dentro = |t: i64, largo: i64| (t + 32768).min((largo << 16) - t + 32768).clamp(0, 65536);
            let cubre = ((dentro(su, w) * dentro(sv, h)) >> 24).min(255) as u32;
            if cubre != 0 {
                let color = if igual { muestra(origen, su, sv) } else { muestra(origen, su * ow / w, sv * oh / h) };
                *p = mezclar(*p, color, cubre * opacidad.min(255) / 255);
            }
        }
    }
}
