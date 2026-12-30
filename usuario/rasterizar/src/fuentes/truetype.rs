//! Contornos TrueType (OpenType, tablas `glyf`, `loca`, `cmap`, `hmtx`): los que
//! van incrustados en PDF (`FontFile2`) y en PostScript (Type 42).

use alloc::vec::Vec;

use super::variacion::Variacion;
use crate::camino::{Camino, Matriz};

pub struct TrueType {
    datos: Vec<u8>,
    glyf: (usize, usize),
    loca: (usize, usize),
    cmap: (usize, usize),
    hmtx: (usize, usize),
    pub unidades: u16,
    loca_larga: bool,
    pub glifos: u16,
    anchos: u16,
}

fn u16_en(d: &[u8], i: usize) -> Option<u16> {
    d.get(i..i.checked_add(2)?).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn i16_en(d: &[u8], i: usize) -> Option<i16> {
    u16_en(d, i).map(|v| v as i16)
}

fn u32_en(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i.checked_add(4)?).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

impl TrueType {
    pub fn leer(datos: Vec<u8>) -> Option<TrueType> {
        // Una colección: la primera fuente.
        let base = if datos.starts_with(b"ttcf") { u32_en(&datos, 12)? as usize } else { 0 };
        let tablas = usize::from(u16_en(&datos, base + 4)?);
        let buscar = |nombre: &[u8; 4]| -> (usize, usize) {
            (0..tablas)
                .filter_map(|k| {
                    let e = base + 12 + 16 * k;
                    if datos.get(e..e + 4)? != nombre {
                        return None;
                    }
                    let desde = u32_en(&datos, e + 8)? as usize;
                    let largo = u32_en(&datos, e + 12)? as usize;
                    Some((desde.min(datos.len()), largo.min(datos.len().saturating_sub(desde))))
                })
                .next()
                .unwrap_or((0, 0))
        };
        let (glyf, loca, cmap, hmtx) = (buscar(b"glyf"), buscar(b"loca"), buscar(b"cmap"), buscar(b"hmtx"));
        let (head, maxp, hhea) = (buscar(b"head"), buscar(b"maxp"), buscar(b"hhea"));
        if glyf.1 == 0 || loca.1 == 0 || head.1 < 54 {
            return None;
        }
        let unidades = u16_en(&datos, head.0 + 18)?.max(16);
        let loca_larga = u16_en(&datos, head.0 + 50)? != 0;
        let de_loca = (loca.1 / if loca_larga { 4 } else { 2 }).saturating_sub(1);
        let glifos = u16_en(&datos, maxp.0 + 4).filter(|_| maxp.1 >= 6).unwrap_or(de_loca.min(65535) as u16);
        let anchos = if hhea.1 >= 36 { u16_en(&datos, hhea.0 + 34)? } else { 0 };
        Some(TrueType { datos, glyf, loca, cmap, hmtx, unidades, loca_larga, glifos, anchos })
    }

    /// El avance del glifo, en unidades de la fuente.
    pub fn avance(&self, gid: u16) -> Option<u16> {
        if self.anchos == 0 {
            return None;
        }
        let k = usize::from(gid.min(self.anchos - 1));
        u16_en(&self.datos, self.hmtx.0 + 4 * k).filter(|_| 4 * k + 2 <= self.hmtx.1)
    }

    fn tramo(&self, gid: u16) -> Option<&[u8]> {
        let k = usize::from(gid);
        if gid >= self.glifos {
            return None;
        }
        let (desde, hasta) = if self.loca_larga {
            (u32_en(&self.datos, self.loca.0 + 4 * k)? as usize, u32_en(&self.datos, self.loca.0 + 4 * k + 4)? as usize)
        } else {
            (
                2 * usize::from(u16_en(&self.datos, self.loca.0 + 2 * k)?),
                2 * usize::from(u16_en(&self.datos, self.loca.0 + 2 * k + 2)?),
            )
        };
        if hasta <= desde || hasta > self.glyf.1 {
            return None;
        }
        self.datos.get(self.glyf.0 + desde..self.glyf.0 + hasta)
    }

    /// El contorno del glifo en unidades de la fuente, llevado por `m`.
    pub fn contorno(&self, gid: u16, m: &Matriz, camino: &mut Camino) {
        self.compuesto(gid, m, camino, 0, None);
    }

    /// Como `contorno`, en la instancia de una fuente variable.
    pub fn contorno_variado(&self, gid: u16, m: &Matriz, camino: &mut Camino, v: &Variacion) {
        self.compuesto(gid, m, camino, 0, Some(v));
    }

    /// Cuánto cambia el avance del glifo en esa instancia, en unidades de la fuente.
    pub fn delta_avance(&self, gid: u16, v: &Variacion) -> f64 {
        let Some(g) = self.tramo(gid) else {
            return v.deltas(gid, &[(0.0, 0.0); 4], None).map_or(0.0, |d| d[1].0 - d[0].0);
        };
        let Some(contornos) = i16_en(g, 0) else { return 0.0 };
        // Los cuatro puntos fantasma van detrás de los del glifo (o de sus partes).
        let n = if contornos >= 0 {
            match usize::from(contornos as u16).checked_sub(1) {
                Some(k) => u16_en(g, 10 + 2 * k).map_or(0, |f| usize::from(f) + 1),
                None => 0,
            }
        } else {
            partes(g)
        };
        let puntos = alloc::vec![(0.0, 0.0); n + 4];
        v.deltas(gid, &puntos, None).map_or(0.0, |d| d[n + 1].0 - d[n].0)
    }

    fn compuesto(&self, gid: u16, m: &Matriz, camino: &mut Camino, hondura: u32, v: Option<&Variacion>) {
        let Some(g) = self.tramo(gid) else { return };
        let Some(contornos) = i16_en(g, 0) else { return };
        if contornos >= 0 {
            let _ = simple(g, contornos as usize, m, camino, v.map(|v| (v, gid)));
            return;
        }
        if hondura >= 6 {
            return;
        }
        let movidas = v.and_then(|v| v.deltas(gid, &alloc::vec![(0.0, 0.0); partes(g) + 4], None));
        let mut pos = 10;
        for k in 0..128 {
            let (Some(banderas), Some(parte)) = (u16_en(g, pos), u16_en(g, pos + 2)) else { return };
            pos += 4;
            let (dx, dy) = if banderas & 0x0001 != 0 {
                let v = (i16_en(g, pos), i16_en(g, pos + 2));
                pos += 4;
                v
            } else {
                let v = (g.get(pos).map(|&b| i16::from(b as i8)), g.get(pos + 1).map(|&b| i16::from(b as i8)));
                pos += 2;
                v
            };
            // Solo desplazamientos; unir por puntos (raro) queda en el origen.
            let (dx, dy) = match (banderas & 0x0002 != 0, dx, dy) {
                (true, Some(x), Some(y)) => (f64::from(x), f64::from(y)),
                _ => (0.0, 0.0),
            };
            let mut f2 = || {
                let v = i16_en(g, pos).map_or(0.0, |v| f64::from(v) / 16384.0);
                pos += 2;
                v
            };
            let (a, b, c, d) = if banderas & 0x0008 != 0 {
                let s = f2();
                (s, 0.0, 0.0, s)
            } else if banderas & 0x0040 != 0 {
                let (x, y) = (f2(), f2());
                (x, 0.0, 0.0, y)
            } else if banderas & 0x0080 != 0 {
                (f2(), f2(), f2(), f2())
            } else {
                (1.0, 0.0, 0.0, 1.0)
            };
            let (mx, my) = movidas.as_ref().and_then(|d| d.get(k)).copied().unwrap_or((0.0, 0.0));
            let interna = Matriz::nueva(a, b, c, d, dx + mx, dy + my).luego(m);
            self.compuesto(parte, &interna, camino, hondura + 1, v);
            if banderas & 0x0020 == 0 {
                return;
            }
        }
    }

    /// Las subtablas de `cmap`: (plataforma, codificación, posición).
    fn subtablas(&self) -> impl Iterator<Item = (u16, u16, usize)> + '_ {
        let (base, largo) = self.cmap;
        let n = if largo >= 4 { u16_en(&self.datos, base + 2).unwrap_or(0) } else { 0 };
        (0..usize::from(n.min(64))).filter_map(move |k| {
            let e = base + 4 + 8 * k;
            Some((u16_en(&self.datos, e)?, u16_en(&self.datos, e + 2)?, base + u32_en(&self.datos, e + 4)? as usize))
        })
    }

    fn en_subtabla(&self, en: usize, codigo: u32) -> Option<u16> {
        en_subtabla(&self.datos, en, codigo)
    }

    fn por(&self, plataforma: u16, codificacion: Option<u16>, codigo: u32) -> Option<u16> {
        self.subtablas()
            .filter(|&(p, e, _)| p == plataforma && codificacion.is_none_or(|c| c == e))
            .find_map(|(_, _, en)| self.en_subtabla(en, codigo).filter(|&g| g != 0))
    }

    /// El glifo de un carácter Unicode.
    pub fn de_unicode(&self, c: u32) -> Option<u16> {
        self.por(3, Some(10), c).or_else(|| self.por(3, Some(1), c)).or_else(|| self.por(0, None, c))
    }

    /// El glifo de un código de byte en una fuente simbólica.
    pub fn de_codigo(&self, c: u8) -> Option<u16> {
        let c = u32::from(c);
        self.por(3, Some(0), 0xF000 + c)
            .or_else(|| self.por(3, Some(0), c))
            .or_else(|| self.por(1, Some(0), c))
            .or_else(|| self.de_unicode(c))
    }
}

/// Una subtabla de `cmap` que empieza en `en`.
fn en_subtabla(d: &[u8], en: usize, codigo: u32) -> Option<u16> {
    match u16_en(d, en)? {
        0 => d.get(en + 6 + usize::try_from(codigo).ok().filter(|&c| c < 256)?).map(|&g| u16::from(g)),
        4 => {
            let c = u16::try_from(codigo).ok()?;
            let n = usize::from(u16_en(d, en + 6)?) / 2;
            let fines = en + 14;
            let inicios = fines + 2 * n + 2;
            let deltas = inicios + 2 * n;
            let desvios = deltas + 2 * n;
            let k = (0..n).find(|&k| u16_en(d, fines + 2 * k).is_some_and(|f| f >= c))?;
            let inicio = u16_en(d, inicios + 2 * k)?;
            if c < inicio {
                return None;
            }
            let delta = u16_en(d, deltas + 2 * k)?;
            let desvio = usize::from(u16_en(d, desvios + 2 * k)?);
            if desvio == 0 {
                return Some(c.wrapping_add(delta));
            }
            let g = u16_en(d, desvios + 2 * k + desvio + 2 * usize::from(c - inicio))?;
            Some(if g == 0 { 0 } else { g.wrapping_add(delta) })
        }
        6 => {
            let primero = u32::from(u16_en(d, en + 6)?);
            let n = u32::from(u16_en(d, en + 8)?);
            let k = codigo.checked_sub(primero).filter(|&k| k < n)?;
            u16_en(d, en + 10 + 2 * k as usize)
        }
        12 => {
            let n = u32_en(d, en + 12)?.min(100_000);
            (0..n as usize).find_map(|k| {
                let g = en + 16 + 12 * k;
                let (a, z) = (u32_en(d, g)?, u32_en(d, g + 4)?);
                if codigo < a || codigo > z {
                    return None;
                }
                u16::try_from(u32_en(d, g + 8)?.checked_add(codigo - a)?).ok()
            })
        }
        _ => None,
    }
}

/// El glifo de un carácter en una tabla `cmap` suelta (formatos 0, 4, 6 y 12).
pub fn glifo_en_cmap(cmap: &[u8], codigo: u32) -> Option<u16> {
    let n = u16_en(cmap, 2)?.min(64);
    // La Unicode completa, la del plano básico, cualquiera de Unicode y la de símbolos.
    for (plataforma, codificacion) in [(3, Some(10)), (3, Some(1)), (0, None), (3, Some(0))] {
        for k in 0..usize::from(n) {
            let e = 4 + 8 * k;
            let (p, c, en) = (u16_en(cmap, e)?, u16_en(cmap, e + 2)?, u32_en(cmap, e + 4)? as usize);
            if p == plataforma
                && codificacion.is_none_or(|x| x == c)
                && let Some(g) = en_subtabla(cmap, en, codigo).filter(|&g| g != 0)
            {
                return Some(g);
            }
        }
    }
    None
}

/// Cuántas partes tiene un glifo compuesto.
fn partes(g: &[u8]) -> usize {
    let mut pos = 10;
    for k in 0..128 {
        let Some(banderas) = u16_en(g, pos) else { return k };
        pos += 4 + if banderas & 0x0001 != 0 { 4 } else { 2 };
        pos += if banderas & 0x0008 != 0 {
            2
        } else if banderas & 0x0040 != 0 {
            4
        } else if banderas & 0x0080 != 0 {
            8
        } else {
            0
        };
        if banderas & 0x0020 == 0 {
            return k + 1;
        }
    }
    128
}

/// Un glifo simple: sus contornos de puntos sobre y fuera de la curva.
fn simple(g: &[u8], contornos: usize, m: &Matriz, camino: &mut Camino, v: Option<(&Variacion, u16)>) -> Option<()> {
    let mut finales = Vec::with_capacity(contornos.min(1024));
    for k in 0..contornos.min(4096) {
        finales.push(usize::from(u16_en(g, 10 + 2 * k)?));
    }
    let puntos = finales.last().map_or(0, |&f| f + 1);
    let instrucciones = usize::from(u16_en(g, 10 + 2 * contornos)?);
    let mut pos = 12 + 2 * contornos + instrucciones;
    let mut banderas = Vec::with_capacity(puntos);
    while banderas.len() < puntos {
        let b = *g.get(pos)?;
        pos += 1;
        banderas.push(b);
        if b & 0x08 != 0 {
            let n = *g.get(pos)?;
            pos += 1;
            for _ in 0..n {
                if banderas.len() < puntos {
                    banderas.push(b);
                }
            }
        }
    }
    let mut coordenadas = |corto: u8, igual: u8| -> Option<Vec<i32>> {
        let mut v = Vec::with_capacity(puntos);
        let mut acumulado = 0i32;
        for &b in &banderas {
            if b & corto != 0 {
                let d = i32::from(*g.get(pos)?);
                pos += 1;
                acumulado += if b & igual != 0 { d } else { -d };
            } else if b & igual == 0 {
                acumulado += i32::from(i16_en(g, pos)?);
                pos += 2;
            }
            v.push(acumulado);
        }
        Some(v)
    };
    let xs = coordenadas(0x02, 0x10)?;
    let ys = coordenadas(0x04, 0x20)?;
    let mut todos: Vec<(f64, f64)> = xs.iter().zip(&ys).map(|(&x, &y)| (f64::from(x), f64::from(y))).collect();
    if let Some((v, gid)) = v {
        todos.extend([(0.0, 0.0); 4]);
        if let Some(d) = v.deltas(gid, &todos, Some(&finales)) {
            for (p, d) in todos.iter_mut().zip(d) {
                *p = (p.0 + d.0, p.1 + d.1);
            }
        }
    }
    let mut desde = 0;
    for &fin in &finales {
        if fin < desde || fin >= puntos {
            return None;
        }
        let p: Vec<(f64, f64, bool)> = (desde..=fin).map(|i| (todos[i].0, todos[i].1, banderas[i] & 1 != 0)).collect();
        contorno_cuadratico(&p, m, camino);
        desde = fin + 1;
    }
    Some(())
}

/// Un contorno de curvas cuadráticas: entre dos puntos fuera de la curva hay uno
/// implícito en el medio.
fn contorno_cuadratico(p: &[(f64, f64, bool)], m: &Matriz, camino: &mut Camino) {
    let n = p.len();
    if n < 2 {
        return;
    }
    let medio = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let en = |i: usize| (p[i % n].0, p[i % n].1);
    // Se empieza en un punto sobre la curva (o en el implícito).
    let (inicio, primero) = match p.iter().position(|q| q.2) {
        Some(k) => (en(k), k + 1),
        None => (medio(en(0), en(1)), 1),
    };
    let t = |q: (f64, f64)| m.aplicar(q.0, q.1);
    let (x, y) = t(inicio);
    camino.mover(x, y);
    let mut actual = inicio;
    let mut control: Option<(f64, f64)> = None;
    let cuadratica = |camino: &mut Camino, a: (f64, f64), c: (f64, f64), b: (f64, f64)| {
        let c1 = t((a.0 + 2.0 / 3.0 * (c.0 - a.0), a.1 + 2.0 / 3.0 * (c.1 - a.1)));
        let c2 = t((b.0 + 2.0 / 3.0 * (c.0 - b.0), b.1 + 2.0 / 3.0 * (c.1 - b.1)));
        let b = t(b);
        camino.curva(c1.0, c1.1, c2.0, c2.1, b.0, b.1);
    };
    for i in primero..primero + n {
        let q = en(i);
        if p[i % n].2 {
            match control.take() {
                Some(c) => cuadratica(camino, actual, c, q),
                None => {
                    let (x, y) = t(q);
                    camino.linea(x, y);
                }
            }
            actual = q;
        } else {
            if let Some(c) = control.take() {
                let b = medio(c, q);
                cuadratica(camino, actual, c, b);
                actual = b;
            }
            control = Some(q);
        }
    }
    if let Some(c) = control {
        cuadratica(camino, actual, c, inicio);
    }
    camino.cerrar();
}
