//! Copiar una imagen con escala, giro libre, opacidad y recorte redondo, con
//! filtro bilineal.

use crate::efectos::Imagen;
use crate::entero::{coseno, seno};
use crate::formas::Forma;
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
    let w = [(256 - fx) * (256 - fy), fx * (256 - fy), (256 - fx) * fy, fx * fy];
    let canal = |s: u32, pesos: &[u32; 4], total: u32| {
        let suma: u64 = (0..4).map(|k| u64::from(p[k] >> s & 0xff) * u64::from(pesos[k])).sum();
        (suma / u64::from(total)) as u32
    };
    if p.iter().all(|p| p >> 24 == 255) {
        return 0xff00_0000 | canal(16, &w, 65536) << 16 | canal(8, &w, 65536) << 8 | canal(0, &w, 65536);
    }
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
    for y in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        let v = i64::from(y - destino.y);
        let (fy, ty) = situar(v, h);
        for (i, p) in p.iter_mut().enumerate() {
            let u = i64::from(x0 - destino.x) + i as i64;
            let (fx, tx) = situar(u, w);
            let k = fy * fila + fx;
            let mezcla = |de: fn(&Corrido) -> i32| {
                let en = |k: usize| i64::from(de(&malla[k]));
                let arriba = en(k) * (256 - tx) + en(k + 1) * tx;
                let abajo = en(k + fila) * (256 - tx) + en(k + fila + 1) * tx;
                // De dieciseisavos por 2^16 a Q16.
                (arriba * (256 - ty) + abajo * ty) >> 4
            };
            // De dónde vino este píxel.
            let su = (u << 16) + 32768 - mezcla(|m| m.0);
            let sv = (v << 16) + 32768 - mezcla(|m| m.1);
            let dentro = |t: i64, largo: i64| (t + 32768).min((largo << 16) - t + 32768).clamp(0, 65536);
            let cubre = ((dentro(su, w) * dentro(sv, h)) >> 24).min(255) as u32;
            if cubre != 0 {
                *p = mezclar(*p, muestra(origen, su * ow / w, sv * oh / h), cubre * opacidad.min(255) / 255);
            }
        }
    }
}
