//! Fuentes variables de TrueType (OpenType `fvar`, `avar` y `gvar`): cuánto se
//! mueve cada punto de un glifo en una instancia.

use alloc::vec::Vec;

fn u16_en(d: &[u8], i: usize) -> Option<u16> {
    d.get(i..i.checked_add(2)?).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i.checked_add(4)?).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn f2d14(d: &[u8], i: usize) -> Option<f64> {
    u16_en(d, i).map(|v| f64::from(v as i16) / 16384.0)
}

fn fijo(d: &[u8], i: usize) -> Option<f64> {
    u32_en(d, i).map(|v| f64::from(v as i32) / 65536.0)
}

/// Los ejes de `fvar`: (etiqueta, mínimo, de fábrica, máximo).
pub fn ejes(fvar: &[u8]) -> Vec<([u8; 4], f64, f64, f64)> {
    let (Some(desde), Some(n), Some(largo)) = (u16_en(fvar, 4), u16_en(fvar, 8), u16_en(fvar, 10)) else { return Vec::new() };
    (0..usize::from(n.min(64)))
        .filter_map(|k| {
            let e = usize::from(desde) + k * usize::from(largo);
            let etiqueta: [u8; 4] = fvar.get(e..e + 4)?.try_into().ok()?;
            Some((etiqueta, fijo(fvar, e + 4)?, fijo(fvar, e + 8)?, fijo(fvar, e + 12)?))
        })
        .collect()
}

/// El tramo de `avar` del eje `eje` aplicado a una coordenada normalizada.
fn por_avar(avar: &[u8], eje: usize, v: f64) -> f64 {
    let mut pos = 8;
    for k in 0..=eje {
        let Some(n) = u16_en(avar, pos) else { return v };
        let n = usize::from(n);
        if k == eje {
            let mut antes: Option<(f64, f64)> = None;
            for i in 0..n {
                let (Some(de), Some(a)) = (f2d14(avar, pos + 2 + 4 * i), f2d14(avar, pos + 4 + 4 * i)) else { return v };
                if v <= de {
                    return match antes {
                        Some((d0, a0)) if de > d0 => a0 + (a - a0) * (v - d0) / (de - d0),
                        _ => a,
                    };
                }
                antes = Some((de, a));
            }
            return antes.map_or(v, |(_, a)| a);
        }
        pos += 2 + 4 * n;
    }
    v
}

/// Una instancia de una fuente variable.
pub struct Variacion {
    gvar: Vec<u8>,
    /// Coordenadas normalizadas, de -1 a 1, por eje.
    coords: Vec<f64>,
}

impl Variacion {
    /// `valores` son (eje, valor en las unidades de `fvar`); lo que no se diga queda
    /// como de fábrica. `None` si la instancia es la de fábrica o la fuente no varía.
    pub fn nueva(fvar: &[u8], avar: &[u8], gvar: Vec<u8>, valores: &[([u8; 4], f64)]) -> Option<Variacion> {
        let coords: Vec<f64> = ejes(fvar)
            .iter()
            .enumerate()
            .map(|(k, &(etiqueta, min, base, max))| {
                let v = valores.iter().find(|v| v.0 == etiqueta).map_or(base, |v| v.1.max(min).min(max));
                let n = if v < base && base > min {
                    (v - base) / (base - min)
                } else if v > base && max > base {
                    (v - base) / (max - base)
                } else {
                    0.0
                };
                por_avar(avar, k, n)
            })
            .collect();
        (coords.iter().any(|&c| c != 0.0) && gvar.len() >= 20).then_some(Variacion { gvar, coords })
    }

    /// Cuánto se mueve cada punto de `puntos` (los del glifo y sus cuatro fantasmas).
    /// Con `finales` (el último punto de cada contorno) se interpolan los que una
    /// variación no nombra.
    pub fn deltas(&self, gid: u16, puntos: &[(f64, f64)], finales: Option<&[usize]>) -> Option<Vec<(f64, f64)>> {
        let d = &self.gvar;
        let ejes = usize::from(u16_en(d, 4)?);
        if ejes != self.coords.len() || gid >= u16_en(d, 12)? {
            return None;
        }
        let compartidas = usize::from(u16_en(d, 6)?);
        let en_compartidas = u32_en(d, 8)? as usize;
        let largas = u16_en(d, 14)? & 1 != 0;
        let base = u32_en(d, 16)? as usize;
        let k = usize::from(gid);
        let (desde, hasta) = if largas {
            (u32_en(d, 20 + 4 * k)? as usize, u32_en(d, 24 + 4 * k)? as usize)
        } else {
            (2 * usize::from(u16_en(d, 20 + 2 * k)?), 2 * usize::from(u16_en(d, 22 + 2 * k)?))
        };
        if hasta <= desde {
            return None;
        }
        let g = d.get(base.checked_add(desde)?..base.checked_add(hasta)?)?;
        let cuantas = u16_en(g, 0)?;
        let mut cabecera = 4;
        let mut datos = usize::from(u16_en(g, 2)?);
        let comunes = if cuantas & 0x8000 != 0 { Some(numeros_de_punto(g, &mut datos)?) } else { None };
        let n = puntos.len();
        let mut suma = alloc::vec![(0.0, 0.0); n];
        for _ in 0..usize::from(cuantas & 0x0FFF) {
            let largo = usize::from(u16_en(g, cabecera)?);
            let indice = u16_en(g, cabecera + 2)?;
            cabecera += 4;
            let pico: Vec<f64> = if indice & 0x8000 != 0 {
                let v = (0..ejes).map(|i| f2d14(g, cabecera + 2 * i)).collect::<Option<_>>()?;
                cabecera += 2 * ejes;
                v
            } else {
                let i = usize::from(indice & 0x0FFF);
                if i >= compartidas {
                    return None;
                }
                (0..ejes).map(|j| f2d14(d, en_compartidas + 2 * (i * ejes + j))).collect::<Option<_>>()?
            };
            let intermedia = if indice & 0x4000 != 0 {
                let de: Vec<f64> = (0..ejes).map(|i| f2d14(g, cabecera + 2 * i)).collect::<Option<_>>()?;
                let a: Vec<f64> = (0..ejes).map(|i| f2d14(g, cabecera + 2 * (ejes + i))).collect::<Option<_>>()?;
                cabecera += 4 * ejes;
                Some((de, a))
            } else {
                None
            };
            let aqui = datos;
            datos += largo;
            let mut peso = 1.0;
            for i in 0..ejes {
                let (p, v) = (pico[i], self.coords[i]);
                if p == 0.0 || v == p {
                    continue;
                }
                let (de, a) = intermedia.as_ref().map_or((p.min(0.0), p.max(0.0)), |(de, a)| (de[i], a[i]));
                if v <= de || v >= a {
                    peso = 0.0;
                    break;
                }
                peso *= if v < p { (v - de) / (p - de) } else { (a - v) / (a - p) };
            }
            if peso == 0.0 {
                continue;
            }
            let mut pos = aqui;
            let propios = if indice & 0x2000 != 0 { Some(numeros_de_punto(g, &mut pos)?) } else { None };
            // Sin números (o con la lista vacía) son todos.
            let cuales = propios.as_ref().or(comunes.as_ref()).filter(|c| !c.is_empty());
            let m = cuales.map_or(n, |c| c.len());
            let xs = empaquetados(g, &mut pos, m)?;
            let ys = empaquetados(g, &mut pos, m)?;
            match cuales {
                None => {
                    for i in 0..n {
                        suma[i].0 += peso * f64::from(xs[i]);
                        suma[i].1 += peso * f64::from(ys[i]);
                    }
                }
                Some(c) => {
                    let mut propio: Vec<Option<(f64, f64)>> = alloc::vec![None; n];
                    for (j, &i) in c.iter().enumerate() {
                        if let Some(p) = propio.get_mut(usize::from(i)) {
                            *p = Some((f64::from(xs[j]), f64::from(ys[j])));
                        }
                    }
                    if let Some(finales) = finales {
                        interpolar(puntos, finales, &mut propio);
                    }
                    for (s, p) in suma.iter_mut().zip(propio) {
                        if let Some(p) = p {
                            s.0 += peso * p.0;
                            s.1 += peso * p.1;
                        }
                    }
                }
            }
        }
        Some(suma)
    }
}

fn numeros_de_punto(d: &[u8], pos: &mut usize) -> Option<Vec<u16>> {
    let mut n = usize::from(*d.get(*pos)?);
    *pos += 1;
    if n & 0x80 != 0 {
        n = (n & 0x7F) << 8 | usize::from(*d.get(*pos)?);
        *pos += 1;
    }
    let mut v = Vec::with_capacity(n);
    let mut actual = 0u16;
    while v.len() < n {
        let c = *d.get(*pos)?;
        *pos += 1;
        for _ in 0..=(c & 0x7F) {
            let paso = if c & 0x80 != 0 {
                let p = u16_en(d, *pos)?;
                *pos += 2;
                p
            } else {
                let p = u16::from(*d.get(*pos)?);
                *pos += 1;
                p
            };
            actual = actual.wrapping_add(paso);
            v.push(actual);
        }
    }
    Some(v)
}

fn empaquetados(d: &[u8], pos: &mut usize, n: usize) -> Option<Vec<i16>> {
    let mut v = Vec::with_capacity(n);
    while v.len() < n {
        let c = *d.get(*pos)?;
        *pos += 1;
        for _ in 0..=(c & 0x3F) {
            let x = if c & 0x80 != 0 {
                0
            } else if c & 0x40 != 0 {
                let x = u16_en(d, *pos)? as i16;
                *pos += 2;
                x
            } else {
                let x = i16::from(*d.get(*pos)? as i8);
                *pos += 1;
                x
            };
            v.push(x);
        }
    }
    Some(v)
}

/// Los puntos sin variación propia siguen a sus vecinos del contorno (gvar, «inferred
/// deltas»).
fn interpolar(puntos: &[(f64, f64)], finales: &[usize], d: &mut [Option<(f64, f64)>]) {
    let dados: Vec<Option<(f64, f64)>> = d.to_vec();
    let mut desde = 0;
    for &fin in finales {
        if fin < desde || fin >= puntos.len() {
            return;
        }
        let con: Vec<usize> = (desde..=fin).filter(|&i| dados[i].is_some()).collect();
        if !con.is_empty() {
            for i in desde..=fin {
                if dados[i].is_some() {
                    continue;
                }
                let a = con.iter().rev().find(|&&j| j < i).or_else(|| con.last()).copied().unwrap_or(i);
                let b = con.iter().find(|&&j| j > i).or_else(|| con.first()).copied().unwrap_or(i);
                let (Some(da), Some(db)) = (dados[a], dados[b]) else { continue };
                let uno = |p: f64, pa: f64, pb: f64, da: f64, db: f64| {
                    if pa == pb {
                        return if da == db { da } else { 0.0 };
                    }
                    let (bajo, dbajo, alto, dalto) = if pa < pb { (pa, da, pb, db) } else { (pb, db, pa, da) };
                    if p <= bajo {
                        dbajo
                    } else if p >= alto {
                        dalto
                    } else {
                        dbajo + (dalto - dbajo) * (p - bajo) / (alto - bajo)
                    }
                };
                d[i] = Some((
                    uno(puntos[i].0, puntos[a].0, puntos[b].0, da.0, db.0),
                    uno(puntos[i].1, puntos[a].1, puntos[b].1, da.1, db.1),
                ));
            }
        }
        desde = fin + 1;
    }
}
