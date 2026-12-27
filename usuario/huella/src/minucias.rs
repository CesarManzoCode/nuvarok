//! Las minucias del esqueleto: fines de cresta y bifurcaciones, con la dirección
//! en que sale la cresta.

use alloc::vec::Vec;

use crate::angulo::{arco, diferencia};
use crate::imagen::{BLOQUE, Procesada, vecinos};

/// Las que se guardan de una toma.
pub const MAXIMO: usize = 96;
/// Dos más cerca que esto son un defecto del esqueleto.
const SEPARACION: i32 = 8;
/// Píxeles que se sigue la cresta para saber su dirección.
const SEGUIR: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Fin,
    Bifurcacion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Minucia {
    pub x: u16,
    pub y: u16,
    pub angulo: u8,
    pub tipo: Tipo,
}

/// El punto al que se llega siguiendo la cresta desde `(x, y)` por `inicio`.
fn seguir(p: &Procesada, x: usize, y: usize, inicio: usize) -> Option<(usize, usize, usize)> {
    const D: [(isize, isize); 8] = [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];
    let mut anterior = (x, y);
    let (dx, dy) = D[inicio];
    let mut actual = (x.checked_add_signed(dx)?, y.checked_add_signed(dy)?);
    let mut largo = 1;
    while largo < SEGUIR {
        let v = vecinos(&p.cresta, p.ancho, p.alto, actual.0, actual.1);
        // El siguiente que no sea de donde se viene ni pegado a ello; primero los rectos.
        let siguiente = [0, 2, 4, 6, 1, 3, 5, 7].into_iter().filter(|&i| v[i]).find_map(|i| {
            let (dx, dy) = D[i];
            let n = (actual.0.checked_add_signed(dx)?, actual.1.checked_add_signed(dy)?);
            (n.0.abs_diff(anterior.0) > 1 || n.1.abs_diff(anterior.1) > 1).then_some(n)
        });
        let Some(n) = siguiente else { break };
        anterior = actual;
        actual = n;
        largo += 1;
    }
    Some((actual.0, actual.1, largo))
}

fn direccion(desde: (usize, usize), hasta: (usize, usize)) -> u8 {
    arco(hasta.1 as i64 - desde.1 as i64, hasta.0 as i64 - desde.0 as i64)
}

/// Las minucias dentro del dedo, lejos de sus bordes y sin los defectos típicos
/// (espolones, puentes y cortes).
pub fn buscar(p: &Procesada) -> Vec<Minucia> {
    let mut v = Vec::new();
    for y in BLOQUE / 2..p.alto.saturating_sub(BLOQUE / 2) {
        for x in BLOQUE / 2..p.ancho.saturating_sub(BLOQUE / 2) {
            if !p.cresta[y * p.ancho + x] {
                continue;
            }
            let n = vecinos(&p.cresta, p.ancho, p.alto, x, y);
            let salidas: Vec<usize> = (0..8).filter(|&i| !n[(i + 7) % 8] && n[i]).collect();
            let tipo = match salidas.len() {
                1 => Tipo::Fin,
                3 => Tipo::Bifurcacion,
                _ => continue,
            };
            // Junto al fondo, los fines son el borde de la huella.
            let margen = BLOQUE / 2;
            if ![(x - margen, y), (x + margen, y), (x, y - margen), (x, y + margen)].iter().all(|&(a, b)| p.en_dedo(a, b)) {
                continue;
            }
            let ramas: Vec<(u8, usize)> = salidas
                .iter()
                .filter_map(|&i| seguir(p, x, y, i))
                .map(|(a, b, largo)| (direccion((x, y), (a, b)), largo))
                .collect();
            // Una rama muy corta es un espolón.
            if ramas.len() != salidas.len() || ramas.iter().any(|r| r.1 < 5) {
                continue;
            }
            let angulo = match tipo {
                Tipo::Fin => ramas[0].0,
                Tipo::Bifurcacion => {
                    // La rama que queda sola frente a las dos más juntas.
                    let par = [(1, 2), (0, 2), (0, 1)];
                    let sola = (0..3).min_by_key(|&i| diferencia(ramas[par[i].0].0, ramas[par[i].1].0)).unwrap_or(0);
                    ramas[sola].0
                }
            };
            v.push(Minucia { x: x as u16, y: y as u16, angulo, tipo });
        }
    }
    // Pares pegados: corte o puente.
    let cerca: Vec<bool> = v
        .iter()
        .enumerate()
        .map(|(i, a)| {
            v.iter().enumerate().any(|(j, b)| {
                let (dx, dy) = (i32::from(a.x) - i32::from(b.x), i32::from(a.y) - i32::from(b.y));
                i != j && dx * dx + dy * dy < SEPARACION * SEPARACION
            })
        })
        .collect();
    let mut limpias: Vec<Minucia> = v.iter().zip(&cerca).filter(|(_, c)| !**c).map(|(m, _)| *m).collect();
    if limpias.len() > MAXIMO {
        // Las más centrales son las que se repiten entre tomas.
        let cx = (p.ancho / 2) as i64;
        let cy = (p.alto / 2) as i64;
        limpias.sort_by_key(|m| (i64::from(m.x) - cx).pow(2) + (i64::from(m.y) - cy).pow(2));
        limpias.truncate(MAXIMO);
    }
    limpias
}
