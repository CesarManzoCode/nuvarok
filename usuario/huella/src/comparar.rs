//! Comparación de dos conjuntos de minucias: cada par parecido sirve de
//! referencia para alinear, y se cuentan las que caen juntas.

use alloc::vec;
use alloc::vec::Vec;

use crate::angulo::{coseno, diferencia, seno};
use crate::minucias::Minucia;

/// Puntuación desde la que dos tomas son del mismo dedo.
pub const UMBRAL: u32 = 250;
/// Con menos parejas que estas nunca se da por buena.
const MINIMO_PAREJAS: u32 = 9;
/// Lo que puede correrse una minucia ya alineada, en píxeles.
const DISTANCIA: i32 = 14;
/// Lo que puede girar su dirección (256 = vuelta).
const GIRO: u8 = 16;
/// El mayor giro del dedo entre tomas que se busca.
const GIRO_DEDO: u8 = 32;

/// De 0 a 1000: el cuadrado de las parejas sobre el producto de lo que cada toma
/// tiene en la zona común.
pub fn puntuar(guardada: &[Minucia], toma: &[Minucia]) -> u32 {
    let mut mejor = 0;
    let mut movidas: Vec<(i32, i32, u8, bool)> = Vec::with_capacity(toma.len());
    let mut usadas = vec![false; guardada.len()];
    for a in toma {
        for b in guardada {
            let giro = b.angulo.wrapping_sub(a.angulo);
            if diferencia(giro, 0) > GIRO_DEDO || a.tipo != b.tipo {
                continue;
            }
            // La toma girada alrededor de `a` y llevada a `b`.
            let (c, s) = (coseno(giro), seno(giro));
            let mut en_toma = 0;
            movidas.clear();
            for m in toma {
                let (dx, dy) = (i32::from(m.x) - i32::from(a.x), i32::from(m.y) - i32::from(a.y));
                let x = i32::from(b.x) + (dx * c - dy * s) / 256;
                let y = i32::from(b.y) + (dx * s + dy * c) / 256;
                let dentro = en_zona(guardada, x, y);
                en_toma += u32::from(dentro);
                movidas.push((x, y, m.angulo.wrapping_add(giro), dentro));
            }
            usadas.fill(false);
            let mut parejas = 0;
            for &(x, y, angulo, _) in &movidas {
                let pareja = guardada
                    .iter()
                    .enumerate()
                    .filter(|(i, g)| !usadas[*i] && diferencia(g.angulo, angulo) <= GIRO)
                    .map(|(i, g)| (i, (i32::from(g.x) - x).pow(2) + (i32::from(g.y) - y).pow(2)))
                    .filter(|p| p.1 <= DISTANCIA * DISTANCIA)
                    .min_by_key(|p| p.1);
                if let Some((i, _)) = pareja {
                    usadas[i] = true;
                    parejas += 1;
                }
            }
            if parejas < MINIMO_PAREJAS {
                continue;
            }
            let en_guardada = guardada.iter().filter(|g| movidas_cubren(&movidas, g)).count() as u32;
            let nota = 1000 * parejas * parejas / (en_toma.max(parejas) * en_guardada.max(parejas));
            mejor = mejor.max(nota);
        }
    }
    mejor
}

/// Si el punto cae en el rectángulo que ocupan las guardadas.
fn en_zona(g: &[Minucia], x: i32, y: i32) -> bool {
    caja(g.iter().map(|m| (i32::from(m.x), i32::from(m.y)))).is_some_and(|c| dentro(c, x, y))
}

fn movidas_cubren(movidas: &[(i32, i32, u8, bool)], g: &Minucia) -> bool {
    caja(movidas.iter().map(|m| (m.0, m.1))).is_some_and(|c| dentro(c, i32::from(g.x), i32::from(g.y)))
}

fn caja(puntos: impl Iterator<Item = (i32, i32)>) -> Option<(i32, i32, i32, i32)> {
    puntos.fold(None, |c, (x, y)| {
        Some(match c {
            None => (x, y, x, y),
            Some((a, b, d, e)) => (a.min(x), b.min(y), d.max(x), e.max(y)),
        })
    })
}

fn dentro((a, b, c, d): (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= a - DISTANCIA && x <= c + DISTANCIA && y >= b - DISTANCIA && y <= d + DISTANCIA
}
