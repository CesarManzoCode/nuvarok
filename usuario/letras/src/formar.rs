//! Formar el texto con las tablas de OpenType: las sustituciones de `GSUB`
//! (simples, múltiples, alternas, de ligadura y de contexto) y el interletraje de
//! `GPOS` o `kern`.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::OnceCell;

use crate::sfnt::{i16_en, u16_en, u32_en};

/// Lo más que crece un texto al sustituir.
const MAX_GLIFOS: usize = 8192;

#[derive(Clone, Copy)]
pub(crate) struct G {
    pub gid: u16,
    /// El carácter del texto del que salió.
    pub celda: u32,
}

/// Dónde está lo que apunta el desvío de 16 bits en `i` de la tabla que empieza en `base`.
fn desvio(d: &[u8], base: usize, i: usize) -> Option<usize> {
    u16_en(d, i).filter(|&o| o != 0).map(|o| base + usize::from(o))
}

/// El índice de `g` en una tabla de cobertura.
fn cobertura(d: &[u8], en: usize, g: u16) -> Option<usize> {
    let n = usize::from(u16_en(d, en + 2)?);
    let (mut a, mut z) = (0, n);
    match u16_en(d, en)? {
        1 => {
            while a < z {
                let m = (a + z) / 2;
                match u16_en(d, en + 4 + 2 * m)? {
                    v if v < g => a = m + 1,
                    v if v > g => z = m,
                    _ => return Some(m),
                }
            }
            None
        }
        2 => {
            while a < z {
                let m = (a + z) / 2;
                let e = en + 4 + 6 * m;
                let (desde, hasta) = (u16_en(d, e)?, u16_en(d, e + 2)?);
                if hasta < g {
                    a = m + 1;
                } else if desde > g {
                    z = m;
                } else {
                    return Some(usize::from(u16_en(d, e + 4)?) + usize::from(g - desde));
                }
            }
            None
        }
        _ => None,
    }
}

/// La clase de `g` en una tabla de clases (0 si no está).
fn clase(d: &[u8], en: Option<usize>, g: u16) -> u16 {
    let buscar = || -> Option<u16> {
        let en = en?;
        match u16_en(d, en)? {
            1 => {
                let k = g.checked_sub(u16_en(d, en + 2)?)?;
                (k < u16_en(d, en + 4)?).then(|| u16_en(d, en + 6 + 2 * usize::from(k))).flatten()
            }
            2 => {
                let (mut a, mut z) = (0, usize::from(u16_en(d, en + 2)?));
                while a < z {
                    let m = (a + z) / 2;
                    let e = en + 4 + 6 * m;
                    let (desde, hasta) = (u16_en(d, e)?, u16_en(d, e + 2)?);
                    if hasta < g {
                        a = m + 1;
                    } else if desde > g {
                        z = m;
                    } else {
                        return u16_en(d, e + 4);
                    }
                }
                None
            }
            _ => None,
        }
    };
    buscar().unwrap_or(0)
}

/// Los glifos que una búsqueda no mira (marcas, bases o ligaduras, según `GDEF`).
#[derive(Clone, Copy)]
struct Salto<'a> {
    gdef: &'a [u8],
    banderas: u16,
}

impl Salto<'_> {
    fn salta(&self, g: u16) -> bool {
        if self.banderas & 0xFF0E == 0 {
            return false;
        }
        let c = clase(self.gdef, desvio(self.gdef, 0, 4), g);
        (c == 1 && self.banderas & 2 != 0)
            || (c == 2 && self.banderas & 4 != 0)
            || (c == 3 && self.banderas & 8 != 0)
            || (c == 3 && self.banderas >> 8 != 0 && clase(self.gdef, desvio(self.gdef, 0, 10), g) != self.banderas >> 8)
    }

    /// El siguiente que sí se mira, después de `i`.
    fn siguiente(&self, b: &[G], i: usize) -> Option<usize> {
        (i + 1..b.len()).find(|&k| !self.salta(b[k].gid))
    }

    fn anterior(&self, b: &[G], i: usize) -> Option<usize> {
        (0..i).rev().find(|&k| !self.salta(b[k].gid))
    }
}

/// Las búsquedas de los rasgos pedidos en una tabla `GSUB` o `GPOS`, en orden, cada
/// una con el valor de su rasgo.
pub(crate) fn busquedas(d: &[u8], rasgos: &[([u8; 4], u32)]) -> Vec<(u16, u32)> {
    let mut salida: Vec<(u16, u32)> = Vec::new();
    let mut leer = || -> Option<()> {
        let guiones = desvio(d, 0, 4)?;
        let lista = desvio(d, 0, 6)?;
        let n = usize::from(u16_en(d, guiones)?.min(256));
        let guion = |etiqueta: &[u8]| {
            (0..n).find_map(|k| {
                let e = guiones + 2 + 6 * k;
                (d.get(e..e + 4)? == etiqueta).then(|| desvio(d, guiones, e + 4)).flatten()
            })
        };
        let elegido = guion(b"latn").or_else(|| guion(b"DFLT")).or_else(|| desvio(d, guiones, guiones + 6))?;
        let idioma = desvio(d, elegido, elegido).or_else(|| desvio(d, elegido, elegido + 8))?;
        let cuantos = usize::from(u16_en(d, idioma + 4)?.min(512));
        let obligado = u16_en(d, idioma + 2)?;
        let total = u16_en(d, lista)?;
        let indices = (0..cuantos).filter_map(|k| u16_en(d, idioma + 6 + 2 * k)).chain((obligado != 0xFFFF).then_some(obligado));
        for i in indices {
            if i >= total {
                continue;
            }
            let e = lista + 2 + 6 * usize::from(i);
            let Some(etiqueta) = d.get(e..e + 4) else { continue };
            let valor = match rasgos.iter().find(|r| r.0 == etiqueta) {
                Some(&(_, v)) => v,
                None if i == obligado => 1,
                None => 0,
            };
            if valor == 0 {
                continue;
            }
            let Some(f) = desvio(d, lista, e + 4) else { continue };
            for k in 0..usize::from(u16_en(d, f + 2)?.min(512)) {
                if let Some(b) = u16_en(d, f + 4 + 2 * k)
                    && !salida.iter().any(|s| s.0 == b)
                {
                    salida.push((b, valor));
                }
            }
        }
        Some(())
    };
    let _ = leer();
    salida.sort_unstable_by_key(|s| s.0);
    salida
}

/// Una búsqueda ya leída.
struct Busqueda {
    tipo: u16,
    banderas: u16,
    /// Ya sin la extensión.
    subtablas: Vec<usize>,
    /// Los glifos con los que puede empezar, un bit cada uno; `None`: cualquiera.
    primeros: Option<Box<[u64]>>,
}

impl Busqueda {
    fn empieza(&self, g: u16) -> bool {
        self.primeros.as_ref().is_none_or(|p| p.get(usize::from(g / 64)).is_some_and(|v| v >> (g % 64) & 1 != 0))
    }
}

/// Las búsquedas de una tabla `GSUB` o `GPOS`, leídas cada una la primera vez que se usa.
struct Busquedas {
    extension: u16,
    hechas: Vec<OnceCell<Option<Busqueda>>>,
}

impl Busquedas {
    fn nuevas(d: &[u8], extension: u16) -> Busquedas {
        let n = if d.len() < 10 { 0 } else { desvio(d, 0, 8).and_then(|l| u16_en(d, l)).unwrap_or(0) };
        Busquedas { extension, hechas: (0..n).map(|_| OnceCell::new()).collect() }
    }

    fn dar(&self, d: &[u8], indice: u16) -> Option<&Busqueda> {
        self.hechas.get(usize::from(indice))?.get_or_init(|| busqueda(d, indice, self.extension)).as_ref()
    }
}

/// Lo que se saca una sola vez de las tablas de una letra.
pub(crate) struct Preparadas {
    gsub: Busquedas,
    gpos: Busquedas,
    /// Las de `kern` en `GPOS`.
    kern: Vec<(u16, u32)>,
}

impl Preparadas {
    pub fn nuevas(gsub: &[u8], gpos: &[u8]) -> Preparadas {
        Preparadas {
            gsub: Busquedas::nuevas(gsub, 7),
            gpos: Busquedas::nuevas(gpos, 9),
            kern: if gpos.len() >= 10 { busquedas(gpos, &[(*b"kern", 1)]) } else { Vec::new() },
        }
    }
}

/// Los glifos que tienen las coberturas con que empiezan las subtablas. Pueden
/// sobrar, nunca faltar; `None` si son demasiados para apuntarlos.
fn primeros(d: &[u8], tipo: u16, subtablas: &[usize]) -> Option<Box<[u64]>> {
    let mut bits: Vec<u64> = Vec::new();
    let mut poner = |g: u16| {
        let k = usize::from(g / 64);
        if k >= bits.len() {
            bits.resize(k + 1, 0);
        }
        bits[k] |= 1u64 << (g % 64);
    };
    let mut queda = 200_000usize;
    for &s in subtablas {
        let lugar = match (tipo, u16_en(d, s)) {
            (5, Some(3)) => s + 6,
            (6, Some(3)) => s + 6 + 2 * usize::from(u16_en(d, s + 2).unwrap_or(0)),
            _ => s + 2,
        };
        let Some(en) = desvio(d, s, lugar) else { continue };
        let (Some(formato), Some(n)) = (u16_en(d, en), u16_en(d, en + 2)) else { continue };
        for k in 0..usize::from(n) {
            let (desde, hasta) = match formato {
                1 => (u16_en(d, en + 4 + 2 * k), u16_en(d, en + 4 + 2 * k)),
                2 => (u16_en(d, en + 4 + 6 * k), u16_en(d, en + 6 + 6 * k)),
                _ => break,
            };
            let (Some(desde), Some(hasta)) = (desde, hasta) else { break };
            queda = queda.checked_sub(1 + usize::from(hasta.saturating_sub(desde)))?;
            (desde..=hasta).for_each(&mut poner);
        }
    }
    Some(bits.into_boxed_slice())
}

fn busqueda(d: &[u8], indice: u16, extension: u16) -> Option<Busqueda> {
    let lista = desvio(d, 0, 8)?;
    if indice >= u16_en(d, lista)? {
        return None;
    }
    let en = desvio(d, lista, lista + 2 + 2 * usize::from(indice))?;
    let (mut tipo, banderas) = (u16_en(d, en)?, u16_en(d, en + 2)?);
    let n = usize::from(u16_en(d, en + 4)?.min(512));
    let mut subtablas: Vec<usize> = (0..n).filter_map(|k| desvio(d, en, en + 6 + 2 * k)).collect();
    if tipo == extension {
        tipo = u16_en(d, *subtablas.first()? + 2)?;
        subtablas = subtablas.iter().filter_map(|&s| Some(s + u32_en(d, s + 4)? as usize)).collect();
    }
    let primeros = primeros(d, tipo, &subtablas);
    Some(Busqueda { tipo, banderas, subtablas, primeros })
}

/// Cómo se compara cada paso de una secuencia de contexto.
#[derive(Clone, Copy)]
enum Como {
    Glifo,
    Clase(Option<usize>),
    Cobertura(usize),
}

impl Como {
    fn es(&self, d: &[u8], valor: u16, g: u16) -> bool {
        match *self {
            Como::Glifo => g == valor,
            Como::Clase(t) => clase(d, t, g) == valor,
            Como::Cobertura(base) => cobertura(d, base + usize::from(valor), g).is_some(),
        }
    }
}

/// Una regla de contexto: cuántos valores hay de cada parte y dónde empiezan.
struct Regla {
    atras: (usize, usize, Como),
    /// Sin el primero, que ya casó.
    entrada: (usize, usize, Como),
    delante: (usize, usize, Como),
    registros: (usize, usize),
}

struct Gsub<'a> {
    d: &'a [u8],
    gdef: &'a [u8],
    busquedas: &'a Busquedas,
    valor: u32,
}

impl Gsub<'_> {
    /// Aplica la búsqueda en `i`; devuelve dónde seguir.
    fn en(&self, b: &mut Vec<G>, i: usize, indice: u16, hondura: u32) -> Option<usize> {
        let q = self.busquedas.dar(self.d, indice)?;
        let salto = Salto { gdef: self.gdef, banderas: q.banderas };
        let g = b.get(i)?.gid;
        if !q.empieza(g) || salto.salta(g) {
            return None;
        }
        q.subtablas.iter().find_map(|&s| self.subtabla(b, i, q.tipo, s, salto, hondura))
    }

    fn subtabla(&self, b: &mut Vec<G>, i: usize, tipo: u16, s: usize, salto: Salto<'_>, hondura: u32) -> Option<usize> {
        let d = self.d;
        let g = b[i].gid;
        let formato = u16_en(d, s)?;
        match tipo {
            1 => {
                let k = cobertura(d, desvio(d, s, s + 2)?, g)?;
                b[i].gid = match formato {
                    1 => g.wrapping_add(u16_en(d, s + 4)?),
                    _ => {
                        if k >= usize::from(u16_en(d, s + 4)?) {
                            return None;
                        }
                        u16_en(d, s + 6 + 2 * k)?
                    }
                };
                Some(i + 1)
            }
            2 | 3 => {
                let k = cobertura(d, desvio(d, s, s + 2)?, g)?;
                if k >= usize::from(u16_en(d, s + 4)?) {
                    return None;
                }
                let serie = desvio(d, s, s + 6 + 2 * k)?;
                let n = usize::from(u16_en(d, serie)?.min(64));
                if tipo == 3 {
                    let k = (self.valor.saturating_sub(1) as usize).min(n.checked_sub(1)?);
                    b[i].gid = u16_en(d, serie + 2 + 2 * k)?;
                    return Some(i + 1);
                }
                if b.len() + n > MAX_GLIFOS {
                    return None;
                }
                let celda = b[i].celda;
                let nuevos: Vec<G> = (0..n).filter_map(|j| Some(G { gid: u16_en(d, serie + 2 + 2 * j)?, celda })).collect();
                let n = nuevos.len();
                b.splice(i..=i, nuevos);
                Some(i + n)
            }
            4 => {
                let k = cobertura(d, desvio(d, s, s + 2)?, g)?;
                if k >= usize::from(u16_en(d, s + 4)?) {
                    return None;
                }
                let serie = desvio(d, s, s + 6 + 2 * k)?;
                for j in 0..usize::from(u16_en(d, serie)?.min(512)) {
                    let liga = desvio(d, serie, serie + 2 + 2 * j)?;
                    let n = usize::from(u16_en(d, liga + 2)?);
                    if !(1..=32).contains(&n) {
                        continue;
                    }
                    let mut usados = [0usize; 32];
                    let mut hallados = 0;
                    let mut p = i;
                    for c in 0..n - 1 {
                        let Some(q) = salto.siguiente(b, p) else { break };
                        if u16_en(d, liga + 4 + 2 * c) != Some(b[q].gid) {
                            break;
                        }
                        usados[c] = q;
                        hallados += 1;
                        p = q;
                    }
                    if hallados != n - 1 {
                        continue;
                    }
                    b[i].gid = u16_en(d, liga)?;
                    for &q in usados[..hallados].iter().rev() {
                        b.remove(q);
                    }
                    return Some(i + 1);
                }
                None
            }
            5 | 6 => self.contexto(b, i, tipo == 6, s, salto, hondura),
            _ => None,
        }
    }

    fn contexto(&self, b: &mut Vec<G>, i: usize, encadenado: bool, s: usize, salto: Salto<'_>, hondura: u32) -> Option<usize> {
        let d = self.d;
        let g = b[i].gid;
        let u = |p: usize| u16_en(d, p).map(usize::from);
        match u16_en(d, s)? {
            formato @ (1 | 2) => {
                let k = cobertura(d, desvio(d, s, s + 2)?, g)?;
                let (atras, entrada, delante, series) = match (formato, encadenado) {
                    (1, _) => (Como::Glifo, Como::Glifo, Como::Glifo, s + 4),
                    (_, false) => (Como::Glifo, Como::Clase(desvio(d, s, s + 4)), Como::Glifo, s + 6),
                    (_, true) => (
                        Como::Clase(desvio(d, s, s + 4)),
                        Como::Clase(desvio(d, s, s + 6)),
                        Como::Clase(desvio(d, s, s + 8)),
                        s + 10,
                    ),
                };
                let k = match entrada {
                    Como::Clase(t) => usize::from(clase(d, t, g)),
                    _ => k,
                };
                if k >= u(series)? {
                    return None;
                }
                let serie = desvio(d, s, series + 2 + 2 * k)?;
                (0..u(serie)?.min(512)).find_map(|j| {
                    let r = desvio(d, serie, serie + 2 + 2 * j)?;
                    let regla = if encadenado {
                        let na = u(r)?;
                        let pe = r + 2 + 2 * na;
                        let ne = u(pe)?.checked_sub(1)?;
                        let pd = pe + 2 + 2 * ne;
                        let nd = u(pd)?;
                        let pr = pd + 2 + 2 * nd;
                        Regla {
                            atras: (na, r + 2, atras),
                            entrada: (ne, pe + 2, entrada),
                            delante: (nd, pd + 2, delante),
                            registros: (u(pr)?, pr + 2),
                        }
                    } else {
                        let ne = u(r)?.checked_sub(1)?;
                        Regla {
                            atras: (0, 0, atras),
                            entrada: (ne, r + 4, entrada),
                            delante: (0, 0, delante),
                            registros: (u(r + 2)?, r + 4 + 2 * ne),
                        }
                    };
                    self.regla(b, i, &regla, salto, hondura)
                })
            }
            3 => {
                let regla = if encadenado {
                    let na = u(s + 2)?;
                    let pe = s + 4 + 2 * na;
                    let ne = u(pe)?.checked_sub(1)?;
                    let pd = pe + 4 + 2 * ne;
                    let nd = u(pd)?;
                    let pr = pd + 2 + 2 * nd;
                    cobertura(d, desvio(d, s, pe + 2)?, g)?;
                    Regla {
                        atras: (na, s + 4, Como::Cobertura(s)),
                        entrada: (ne, pe + 4, Como::Cobertura(s)),
                        delante: (nd, pd + 2, Como::Cobertura(s)),
                        registros: (u(pr)?, pr + 2),
                    }
                } else {
                    let n = u(s + 2)?.checked_sub(1)?;
                    cobertura(d, desvio(d, s, s + 6)?, g)?;
                    Regla {
                        atras: (0, 0, Como::Glifo),
                        entrada: (n, s + 8, Como::Cobertura(s)),
                        delante: (0, 0, Como::Glifo),
                        registros: (u(s + 4)?, s + 8 + 2 * n),
                    }
                };
                self.regla(b, i, &regla, salto, hondura)
            }
            _ => None,
        }
    }

    /// Comprueba la regla en `i` y, si casa, aplica sus búsquedas.
    fn regla(&self, b: &mut Vec<G>, i: usize, r: &Regla, salto: Salto<'_>, hondura: u32) -> Option<usize> {
        let d = self.d;
        if r.atras.0 > 64 || r.entrada.0 > 64 || r.delante.0 > 64 {
            return None;
        }
        let mut p = i;
        let mut posiciones = [0usize; 65];
        posiciones[0] = i;
        for k in 0..r.entrada.0 {
            p = salto.siguiente(b, p)?;
            if !r.entrada.2.es(d, u16_en(d, r.entrada.1 + 2 * k)?, b[p].gid) {
                return None;
            }
            posiciones[k + 1] = p;
        }
        let mut q = p;
        for k in 0..r.delante.0 {
            q = salto.siguiente(b, q)?;
            if !r.delante.2.es(d, u16_en(d, r.delante.1 + 2 * k)?, b[q].gid) {
                return None;
            }
        }
        let mut q = i;
        for k in 0..r.atras.0 {
            q = salto.anterior(b, q)?;
            if !r.atras.2.es(d, u16_en(d, r.atras.1 + 2 * k)?, b[q].gid) {
                return None;
            }
        }
        let largo = r.entrada.0 + 1;
        let mut fin = p as isize + 1;
        if hondura < 5 {
            for k in 0..r.registros.0.min(64) {
                let paso = usize::from(u16_en(d, r.registros.1 + 4 * k)?);
                let cual = u16_en(d, r.registros.1 + 4 * k + 2)?;
                if paso >= largo {
                    continue;
                }
                let antes = b.len() as isize;
                let donde = posiciones[paso];
                if donde >= b.len() || self.en(b, donde, cual, hondura + 1).is_none() {
                    continue;
                }
                // Lo que creció o se juntó mueve lo que sigue.
                let cambio = b.len() as isize - antes;
                fin += cambio;
                for pos in posiciones.iter_mut().take(largo).skip(paso + 1) {
                    *pos = pos.saturating_add_signed(cambio);
                }
            }
        }
        Some((fin.max(i as isize + 1) as usize).min(b.len()))
    }
}

/// Aplica las búsquedas de `plan` (lo que dio `busquedas` para `gsub`).
pub(crate) fn sustituir(gsub: &[u8], gdef: &[u8], p: &Preparadas, plan: &[(u16, u32)], b: &mut Vec<G>) {
    let mut pasos = 0usize;
    for &(indice, valor) in plan {
        let Some(q) = p.gsub.dar(gsub, indice) else { continue };
        let s = Gsub { d: gsub, gdef, busquedas: &p.gsub, valor };
        let mut i = 0;
        while i < b.len() && pasos < 200_000 {
            // Casi ninguna búsqueda empieza con los glifos del texto.
            if !q.empieza(b[i].gid) {
                i += 1;
                continue;
            }
            pasos += 1;
            i = s.en(b, i, indice, 0).unwrap_or(i + 1);
        }
    }
}

/// (desplazamiento x, avance x) que da un registro de valores, y lo que mide.
fn valores(d: &[u8], en: usize, formato: u16) -> (i32, i32, usize) {
    let mut p = en;
    let (mut x, mut avance) = (0, 0);
    for bit in 0..8 {
        if formato & (1 << bit) == 0 {
            continue;
        }
        let v = i32::from(i16_en(d, p).unwrap_or(0));
        match bit {
            0 => x = v,
            2 => avance = v,
            _ => {}
        }
        p += 2;
    }
    (x, avance, p - en)
}

fn largo_de(formato: u16) -> usize {
    2 * (formato & 0xFF).count_ones() as usize
}

/// El ajuste de un par en una subtabla de `GPOS` de tipo 2.
fn par(d: &[u8], s: usize, a: u16, b: u16) -> Option<(i32, i32)> {
    let formato = u16_en(d, s)?;
    let k = cobertura(d, desvio(d, s, s + 2)?, a)?;
    let (f1, f2) = (u16_en(d, s + 4)?, u16_en(d, s + 6)?);
    match formato {
        1 => {
            if k >= usize::from(u16_en(d, s + 8)?) {
                return None;
            }
            let serie = desvio(d, s, s + 10 + 2 * k)?;
            let paso = 2 + largo_de(f1) + largo_de(f2);
            let (mut x, mut z) = (0, usize::from(u16_en(d, serie)?));
            while x < z {
                let m = (x + z) / 2;
                let e = serie + 2 + paso * m;
                match u16_en(d, e)? {
                    v if v < b => x = m + 1,
                    v if v > b => z = m,
                    _ => {
                        let v = valores(d, e + 2, f1);
                        return Some((v.0, v.1));
                    }
                }
            }
            None
        }
        2 => {
            let c1 = usize::from(clase(d, desvio(d, s, s + 8), a));
            let c2 = usize::from(clase(d, desvio(d, s, s + 10), b));
            let (n1, n2) = (usize::from(u16_en(d, s + 12)?), usize::from(u16_en(d, s + 14)?));
            if c1 >= n1 || c2 >= n2 {
                return None;
            }
            let v = valores(d, s + 16 + (c1 * n2 + c2) * (largo_de(f1) + largo_de(f2)), f1);
            Some((v.0, v.1))
        }
        _ => None,
    }
}

/// El interletraje entre cada glifo y el siguiente: (desplazamiento, avance) en
/// unidades de la fuente, que se suman en `salida`.
pub(crate) fn interletrar(gpos: &[u8], kern: &[u8], gdef: &[u8], p: &Preparadas, b: &[G], rasgos: &[([u8; 4], u32)], salida: &mut [(i32, i32)]) {
    if b.len() < 2 || rasgos.iter().any(|r| &r.0 == b"kern" && r.1 == 0) {
        return;
    }
    if !p.kern.is_empty() {
        for &(indice, _) in &p.kern {
            let Some(q) = p.gpos.dar(gpos, indice).filter(|q| q.tipo == 2) else { continue };
            let salto = Salto { gdef, banderas: q.banderas };
            for i in 0..b.len() {
                if !q.empieza(b[i].gid) || salto.salta(b[i].gid) {
                    continue;
                }
                let Some(j) = salto.siguiente(b, i) else { continue };
                if let Some((x, avance)) = q.subtablas.iter().find_map(|&s| par(gpos, s, b[i].gid, b[j].gid)) {
                    salida[i].0 += x;
                    salida[i].1 += avance;
                }
            }
        }
        return;
    }
    // La tabla `kern` de siempre, formato 0.
    if u16_en(kern, 0) != Some(0) {
        return;
    }
    let mut en = 4;
    for _ in 0..u16_en(kern, 2).unwrap_or(0).min(32) {
        let (Some(largo), Some(cubre)) = (u16_en(kern, en + 2), u16_en(kern, en + 4)) else { return };
        if cubre >> 8 == 0 && cubre & 7 == 1 {
            let n = usize::from(u16_en(kern, en + 6).unwrap_or(0));
            for i in 0..b.len() - 1 {
                let clave = u32::from(b[i].gid) << 16 | u32::from(b[i + 1].gid);
                let (mut a, mut z) = (0, n);
                while a < z {
                    let m = (a + z) / 2;
                    let e = en + 14 + 6 * m;
                    let Some(v) = u32_en(kern, e) else { break };
                    if v < clave {
                        a = m + 1;
                    } else if v > clave {
                        z = m;
                    } else {
                        salida[i].1 += i32::from(i16_en(kern, e + 4).unwrap_or(0));
                        break;
                    }
                }
            }
        }
        en += usize::from(largo).max(6);
    }
}
