//! Fuentes CFF (Adobe TN 5176) con sus contornos en charstrings de Type 2 (TN
//! 5177): `FontFile3` de PDF (Type1C y CIDFontType0C) y la tabla `CFF ` de
//! OpenType.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::tablas::{CADENAS, ESTANDAR};
use crate::camino::{Camino, Matriz};
use crate::numeros::{absoluto, piso, raiz};

/// Un INDEX: dónde empieza cada elemento dentro de `datos`.
#[derive(Default, Clone)]
struct Indice {
    cortes: Vec<usize>,
}

impl Indice {
    fn largo(&self) -> usize {
        self.cortes.len().saturating_sub(1)
    }

    fn en<'a>(&self, datos: &'a [u8], i: usize) -> Option<&'a [u8]> {
        datos.get(*self.cortes.get(i)?..*self.cortes.get(i + 1)?)
    }
}

/// Lee un INDEX en `pos`; devuelve además dónde acaba.
fn indice(d: &[u8], pos: usize) -> Option<(Indice, usize)> {
    let n = usize::from(u16::from_be_bytes([*d.get(pos)?, *d.get(pos + 1)?]));
    if n == 0 {
        return Some((Indice::default(), pos + 2));
    }
    let ancho = usize::from(*d.get(pos + 2)?);
    if !(1..=4).contains(&ancho) {
        return None;
    }
    let base = pos + 3 + (n + 1) * ancho - 1;
    let mut cortes = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let p = pos + 3 + k * ancho;
        let v = d.get(p..p + ancho)?.iter().fold(0usize, |v, &b| v << 8 | usize::from(b));
        let corte = base.checked_add(v)?;
        if corte > d.len() || cortes.last().is_some_and(|&a| corte < a) {
            return None;
        }
        cortes.push(corte);
    }
    let fin = *cortes.last()?;
    Some((Indice { cortes }, fin))
}

/// Las parejas (operador, operandos) de un DICT; los operadores de dos bytes van
/// como 1200 + el segundo.
fn dict(d: &[u8]) -> Vec<(u16, Vec<f64>)> {
    let mut salida = Vec::new();
    let mut operandos = Vec::new();
    let mut i = 0;
    while i < d.len() && salida.len() < 256 {
        let b = d[i];
        i += 1;
        let byte = |i: usize| d.get(i).copied().unwrap_or(0);
        match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    1200 + u16::from(byte(i - 1))
                } else {
                    u16::from(b)
                };
                salida.push((op, core::mem::take(&mut operandos)));
            }
            28 => {
                operandos.push(f64::from(i16::from_be_bytes([byte(i), byte(i + 1)])));
                i += 2;
            }
            29 => {
                operandos.push(f64::from(i32::from_be_bytes([byte(i), byte(i + 1), byte(i + 2), byte(i + 3)])));
                i += 4;
            }
            30 => {
                let mut texto = String::new();
                'real: while i < d.len() && texto.len() < 64 {
                    let v = d[i];
                    i += 1;
                    for n in [v >> 4, v & 15] {
                        match n {
                            0..=9 => texto.push(char::from(b'0' + n)),
                            0xA => texto.push('.'),
                            0xB => texto.push('e'),
                            0xC => texto.push_str("e-"),
                            0xE => texto.push('-'),
                            0xF => break 'real,
                            _ => {}
                        }
                    }
                }
                operandos.push(texto.parse().unwrap_or(0.0));
            }
            32..=246 => operandos.push(f64::from(i32::from(b) - 139)),
            247..=250 => {
                operandos.push(f64::from((i32::from(b) - 247) * 256 + i32::from(byte(i)) + 108));
                i += 1;
            }
            251..=254 => {
                operandos.push(f64::from(-(i32::from(b) - 251) * 256 - i32::from(byte(i)) - 108));
                i += 1;
            }
            _ => {}
        }
        if operandos.len() > 64 {
            operandos.clear();
        }
    }
    salida
}

fn valor<'a>(d: &'a [(u16, Vec<f64>)], op: u16) -> Option<&'a [f64]> {
    d.iter().find(|(o, _)| *o == op).map(|(_, v)| v.as_slice())
}

fn entero(d: &[(u16, Vec<f64>)], op: u16) -> Option<usize> {
    valor(d, op)?.first().filter(|&&v| v >= 0.0).map(|&v| v as usize)
}

fn matriz_de(d: &[(u16, Vec<f64>)]) -> Option<Matriz> {
    match valor(d, 1207)? {
        [a, b, c, e, f, g] => Some(Matriz::nueva(*a, *b, *c, *e, *f, *g)),
        _ => None,
    }
}

/// Lo de cada diccionario de fuente (uno solo si no es CID).
struct Privado {
    subrutinas: Indice,
    ancho_de_siempre: f64,
    ancho_base: f64,
    matriz: Option<Matriz>,
}

fn leer_privado(d: &[u8], dict_fuente: &[(u16, Vec<f64>)]) -> Privado {
    let mut p = Privado { subrutinas: Indice::default(), ancho_de_siempre: 0.0, ancho_base: 0.0, matriz: matriz_de(dict_fuente) };
    if let Some([largo, desde]) = valor(dict_fuente, 18) {
        let (largo, desde) = (*largo as usize, *desde as usize);
        if let Some(trozo) = d.get(desde..desde.saturating_add(largo)) {
            let privado = dict(trozo);
            p.ancho_de_siempre = valor(&privado, 20).and_then(|v| v.first().copied()).unwrap_or(0.0);
            p.ancho_base = valor(&privado, 21).and_then(|v| v.first().copied()).unwrap_or(0.0);
            if let Some(s) = entero(&privado, 19)
                && let Some((i, _)) = indice(d, desde.saturating_add(s))
            {
                p.subrutinas = i;
            }
        }
    }
    p
}

pub struct Cff {
    datos: Vec<u8>,
    cadenas: Indice,
    globales: Indice,
    glifos: Indice,
    pub cid: bool,
    /// Por glifo: su SID (o CID, en una fuente CID).
    juego: Vec<u16>,
    codificacion: [u16; 256],
    privados: Vec<Privado>,
    de_cada_glifo: Vec<u8>,
    matriz: Option<Matriz>,
}

impl Cff {
    /// Lee un CFF (o el de una fuente OpenType).
    pub fn leer(datos: Vec<u8>) -> Option<Cff> {
        let datos = if datos.starts_with(b"OTTO") {
            let n = usize::from(u16::from_be_bytes([*datos.get(4)?, *datos.get(5)?]));
            let (desde, largo) = (0..n).find_map(|k| {
                let e = datos.get(12 + 16 * k..28 + 16 * k)?;
                let u = |i: usize| u32::from_be_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]) as usize;
                (&e[..4] == b"CFF ").then(|| (u(8), u(12)))
            })?;
            datos.get(desde..desde.saturating_add(largo))?.to_vec()
        } else {
            datos
        };
        let d = datos.as_slice();
        let cabecera = usize::from(*d.get(2)?);
        let (_, p) = indice(d, cabecera)?;
        let (arriba, p) = indice(d, p)?;
        let (cadenas, p) = indice(d, p)?;
        let (globales, _) = indice(d, p)?;
        let top = dict(arriba.en(d, 0)?);
        let (glifos, _) = indice(d, entero(&top, 17)?)?;
        let n = glifos.largo().min(65535);
        if n == 0 {
            return None;
        }
        let cid = valor(&top, 1230).is_some();
        // El juego de glifos (charset).
        let mut juego: Vec<u16> = alloc::vec![0; n];
        match entero(&top, 15).unwrap_or(0) {
            0 => {
                for (i, s) in juego.iter_mut().enumerate() {
                    *s = i as u16;
                }
            }
            1 | 2 => {}
            pos => {
                let formato = *d.get(pos)?;
                let mut p = pos + 1;
                let mut i = 1;
                let par = |p: usize| d.get(p..p + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
                while i < n {
                    let primero = par(p)?;
                    p += 2;
                    let cuantos = match formato {
                        0 => 0,
                        1 => {
                            let c = usize::from(*d.get(p)?);
                            p += 1;
                            c
                        }
                        _ => {
                            let c = usize::from(par(p)?);
                            p += 2;
                            c
                        }
                    };
                    for k in 0..=cuantos {
                        if i < n {
                            juego[i] = primero.wrapping_add(k as u16);
                            i += 1;
                        }
                    }
                }
            }
        }
        let (mut privados, mut de_cada_glifo) = (Vec::new(), Vec::new());
        if cid {
            let (fuentes, _) = indice(d, entero(&top, 1236)?)?;
            for k in 0..fuentes.largo().min(256) {
                privados.push(leer_privado(d, &dict(fuentes.en(d, k)?)));
            }
            let pos = entero(&top, 1237)?;
            de_cada_glifo = alloc::vec![0; n];
            let par = |p: usize| d.get(p..p + 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])));
            match *d.get(pos)? {
                0 => {
                    for (i, f) in de_cada_glifo.iter_mut().enumerate() {
                        *f = *d.get(pos + 1 + i)?;
                    }
                }
                _ => {
                    let cuantos = par(pos + 1)?;
                    for k in 0..cuantos {
                        let e = pos + 3 + 3 * k;
                        let (desde, fuente, hasta) = (par(e)?, *d.get(e + 2)?, par(e + 3)?);
                        for i in desde..hasta.min(n) {
                            de_cada_glifo[i] = fuente;
                        }
                    }
                }
            }
        } else {
            privados.push(leer_privado(d, &top));
            // La matriz de arriba ya es la de la fuente.
            privados[0].matriz = None;
        }
        let matriz = matriz_de(&top);
        let mut cff = Cff { datos, cadenas, globales, glifos, cid, juego, codificacion: [0; 256], privados, de_cada_glifo, matriz };
        if !cid {
            cff.leer_codificacion(entero(&top, 16).unwrap_or(0));
        }
        Some(cff)
    }

    fn leer_codificacion(&mut self, pos: usize) {
        let mut codigos = [0u16; 256];
        match pos {
            0 => {
                for (c, g) in codigos.iter_mut().enumerate() {
                    *g = self.de_nombre(ESTANDAR[c]).unwrap_or(0);
                }
            }
            1 => {}
            _ => {
                let d = &self.datos;
                let formato = d.get(pos).copied().unwrap_or(0);
                let n = usize::from(d.get(pos + 1).copied().unwrap_or(0));
                let mut p = pos + 2;
                let mut gid = 1u16;
                if formato & 0x7F == 0 {
                    for _ in 0..n {
                        if let Some(&c) = d.get(p) {
                            codigos[usize::from(c)] = gid;
                        }
                        p += 1;
                        gid = gid.wrapping_add(1);
                    }
                } else {
                    for _ in 0..n {
                        let (Some(&primero), Some(&mas)) = (d.get(p), d.get(p + 1)) else { break };
                        p += 2;
                        for k in 0..=mas {
                            codigos[usize::from(primero.wrapping_add(k))] = gid;
                            gid = gid.wrapping_add(1);
                        }
                    }
                }
                if formato & 0x80 != 0 {
                    let extras = usize::from(d.get(p).copied().unwrap_or(0));
                    let mut p = p + 1;
                    let mut suplementos = Vec::new();
                    for _ in 0..extras {
                        let (Some(&c), Some(&a), Some(&b)) = (d.get(p), d.get(p + 1), d.get(p + 2)) else { break };
                        suplementos.push((c, u16::from_be_bytes([a, b])));
                        p += 3;
                    }
                    for (c, sid) in suplementos {
                        if let Some(g) = self.juego.iter().position(|&s| s == sid) {
                            codigos[usize::from(c)] = g as u16;
                        }
                    }
                }
            }
        }
        self.codificacion = codigos;
    }

    fn cadena(&self, sid: u16) -> String {
        match CADENAS.get(usize::from(sid)) {
            Some(s) => s.to_string(),
            None => self
                .cadenas
                .en(&self.datos, usize::from(sid) - CADENAS.len())
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default(),
        }
    }

    pub fn de_nombre(&self, nombre: &str) -> Option<u16> {
        if nombre == ".notdef" {
            return Some(0);
        }
        self.juego.iter().position(|&sid| self.cadena(sid) == nombre).map(|g| g as u16)
    }

    pub fn de_cid(&self, cid: u16) -> u16 {
        if !self.cid {
            return cid;
        }
        self.juego.iter().position(|&c| c == cid).map_or(0, |g| g as u16)
    }

    pub fn de_codigo(&self, c: u8) -> u16 {
        self.codificacion[usize::from(c)]
    }

    pub fn nombre(&self, gid: u16) -> String {
        self.juego.get(usize::from(gid)).map(|&sid| self.cadena(sid)).unwrap_or_default()
    }

    fn privado(&self, gid: u16) -> Option<&Privado> {
        let k = self.de_cada_glifo.get(usize::from(gid)).copied().unwrap_or(0);
        self.privados.get(usize::from(k)).or_else(|| self.privados.first())
    }

    /// De unidades del glifo a unidades de texto (cuadratín = 1).
    fn matriz_de_glifo(&self, gid: u16) -> Matriz {
        let fd = self.privado(gid).and_then(|p| p.matriz);
        match (fd, self.matriz) {
            (Some(a), Some(b)) => a.luego(&b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => Matriz::escala(0.001, 0.001),
        }
    }

    /// Traza el glifo (en cuadratines, llevado por `m`) y devuelve su avance.
    pub fn contorno(&self, gid: u16, m: &Matriz, camino: &mut Camino) -> f64 {
        let propia = self.matriz_de_glifo(gid);
        let total = propia.luego(m);
        let Some(p) = self.privado(gid) else { return 0.0 };
        let mut t = Type2 {
            cff: self,
            locales: &p.subrutinas,
            m: total,
            pila: Vec::with_capacity(48),
            guardados: [0.0; 32],
            x: 0.0,
            y: 0.0,
            abierto: false,
            ramas: 0,
            ancho: None,
            base: p.ancho_base,
            pasos: 0,
            fin: false,
        };
        if let Some(c) = self.glifos.en(&self.datos, usize::from(gid)) {
            t.correr(c, camino, 0);
        }
        if t.abierto {
            camino.cerrar();
        }
        let ancho = t.ancho.filter(|a| !a.is_nan()).unwrap_or(p.ancho_de_siempre);
        ancho * propia.a
    }
}

struct Type2<'a> {
    cff: &'a Cff,
    locales: &'a Indice,
    m: Matriz,
    pila: Vec<f64>,
    guardados: [f64; 32],
    x: f64,
    y: f64,
    abierto: bool,
    /// Zonas de pistas declaradas.
    ramas: usize,
    ancho: Option<f64>,
    base: f64,
    pasos: u32,
    fin: bool,
}

fn sesgo(n: usize) -> i64 {
    if n < 1240 {
        107
    } else if n < 33900 {
        1131
    } else {
        32768
    }
}

impl Type2<'_> {
    /// El primer operador que limpia la pila puede llevar delante el ancho.
    fn tomar_ancho(&mut self, sobra: bool) {
        if self.ancho.is_none() {
            if sobra && !self.pila.is_empty() {
                self.ancho = Some(self.base + self.pila.remove(0));
            } else {
                // Sin ancho propio vale el de siempre: se marca como visto.
                self.ancho = Some(f64::NAN);
            }
        }
    }

    fn mover(&mut self, camino: &mut Camino, dx: f64, dy: f64) {
        if self.abierto {
            camino.cerrar();
        }
        self.x += dx;
        self.y += dy;
        let (x, y) = self.m.aplicar(self.x, self.y);
        camino.mover(x, y);
        self.abierto = true;
    }

    fn linea(&mut self, camino: &mut Camino, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        let (x, y) = self.m.aplicar(self.x, self.y);
        camino.linea(x, y);
    }

    #[allow(clippy::too_many_arguments)]
    fn curva(&mut self, camino: &mut Camino, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        let p1 = (self.x + a, self.y + b);
        let p2 = (p1.0 + c, p1.1 + d);
        self.x = p2.0 + e;
        self.y = p2.1 + f;
        let (p1, p2, p3) = (self.m.aplicar(p1.0, p1.1), self.m.aplicar(p2.0, p2.1), self.m.aplicar(self.x, self.y));
        camino.curva(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
    }

    fn sacar(&mut self) -> f64 {
        self.pila.pop().unwrap_or(0.0)
    }

    fn correr(&mut self, codigo: &[u8], camino: &mut Camino, hondura: u32) {
        let mut i = 0;
        while i < codigo.len() && !self.fin {
            self.pasos += 1;
            if self.pasos > 100_000 || self.pila.len() > 96 {
                self.fin = true;
                return;
            }
            let b = codigo[i];
            i += 1;
            let byte = |i: usize| codigo.get(i).copied().unwrap_or(0);
            match b {
                28 => {
                    self.pila.push(f64::from(i16::from_be_bytes([byte(i), byte(i + 1)])));
                    i += 2;
                }
                32..=246 => self.pila.push(f64::from(i32::from(b) - 139)),
                247..=250 => {
                    self.pila.push(f64::from((i32::from(b) - 247) * 256 + i32::from(byte(i)) + 108));
                    i += 1;
                }
                251..=254 => {
                    self.pila.push(f64::from(-(i32::from(b) - 251) * 256 - i32::from(byte(i)) - 108));
                    i += 1;
                }
                255 => {
                    let v = i32::from_be_bytes([byte(i), byte(i + 1), byte(i + 2), byte(i + 3)]);
                    self.pila.push(f64::from(v) / 65536.0);
                    i += 4;
                }
                1 | 3 | 18 | 23 => {
                    self.tomar_ancho(self.pila.len() % 2 != 0);
                    self.ramas += self.pila.len() / 2;
                    self.pila.clear();
                }
                19 | 20 => {
                    // Delante de la máscara puede venir un vstem sin nombrar.
                    self.tomar_ancho(self.pila.len() % 2 != 0);
                    self.ramas += self.pila.len() / 2;
                    self.pila.clear();
                    i += self.ramas.div_ceil(8);
                }
                21 => {
                    self.tomar_ancho(self.pila.len() > 2);
                    let dy = self.sacar();
                    let dx = self.sacar();
                    self.mover(camino, dx, dy);
                    self.pila.clear();
                }
                22 | 4 => {
                    self.tomar_ancho(self.pila.len() > 1);
                    let v = self.sacar();
                    if b == 22 { self.mover(camino, v, 0.0) } else { self.mover(camino, 0.0, v) }
                    self.pila.clear();
                }
                5 => {
                    for par in core::mem::take(&mut self.pila).chunks_exact(2) {
                        self.linea(camino, par[0], par[1]);
                    }
                }
                6 | 7 => {
                    let mut horizontal = b == 6;
                    for v in core::mem::take(&mut self.pila) {
                        if horizontal { self.linea(camino, v, 0.0) } else { self.linea(camino, 0.0, v) }
                        horizontal = !horizontal;
                    }
                }
                8 => {
                    for c in core::mem::take(&mut self.pila).chunks_exact(6) {
                        self.curva(camino, c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                }
                24 => {
                    let p = core::mem::take(&mut self.pila);
                    let curvas = p.len().saturating_sub(2) / 6;
                    for c in p.chunks_exact(6).take(curvas) {
                        self.curva(camino, c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                    if let Some(r) = p.get(curvas * 6..curvas * 6 + 2) {
                        self.linea(camino, r[0], r[1]);
                    }
                }
                25 => {
                    let p = core::mem::take(&mut self.pila);
                    let lineas = p.len().saturating_sub(6) / 2;
                    for r in p.chunks_exact(2).take(lineas) {
                        self.linea(camino, r[0], r[1]);
                    }
                    if let Some(c) = p.get(lineas * 2..lineas * 2 + 6) {
                        self.curva(camino, c[0], c[1], c[2], c[3], c[4], c[5]);
                    }
                }
                26 | 27 => {
                    let p = core::mem::take(&mut self.pila);
                    let mut k = p.len() % 2;
                    let mut suelto = if k == 1 { p[0] } else { 0.0 };
                    while k + 4 <= p.len() {
                        let c = &p[k..k + 4];
                        if b == 26 {
                            self.curva(camino, suelto, c[0], c[1], c[2], 0.0, c[3]);
                        } else {
                            self.curva(camino, c[0], suelto, c[1], c[2], c[3], 0.0);
                        }
                        suelto = 0.0;
                        k += 4;
                    }
                }
                30 | 31 => {
                    let p = core::mem::take(&mut self.pila);
                    let mut horizontal = b == 31;
                    let mut k = 0;
                    while k + 4 <= p.len() {
                        let c = &p[k..k + 4];
                        // El último puede traer la quinta cifra.
                        let ultimo = if p.len() - k == 5 { p[k + 4] } else { 0.0 };
                        if horizontal {
                            self.curva(camino, c[0], 0.0, c[1], c[2], ultimo, c[3]);
                        } else {
                            self.curva(camino, 0.0, c[0], c[1], c[2], c[3], ultimo);
                        }
                        horizontal = !horizontal;
                        k += if p.len() - k == 5 { 5 } else { 4 };
                    }
                }
                10 | 29 => {
                    if hondura < 10 {
                        let indice = if b == 10 { self.locales } else { &self.cff.globales };
                        let n = self.sacar() as i64 + sesgo(indice.largo());
                        let cff = self.cff;
                        if let Ok(n) = usize::try_from(n)
                            && let Some(s) = indice.en(&cff.datos, n)
                        {
                            self.correr(s, camino, hondura + 1);
                        }
                    }
                }
                11 => return,
                14 => {
                    self.tomar_ancho(self.pila.len() == 1 || self.pila.len() == 5);
                    if self.pila.len() >= 4 {
                        self.compuesto(camino, hondura);
                    }
                    self.fin = true;
                }
                12 => {
                    let op = byte(i);
                    i += 1;
                    self.de_dos(op, camino);
                }
                _ => self.pila.clear(),
            }
        }
    }

    /// `endchar` con cuatro cifras: una letra y su acento, por la codificación
    /// estándar (como `seac`).
    fn compuesto(&mut self, camino: &mut Camino, hondura: u32) {
        if hondura > 4 {
            return;
        }
        let acento = self.sacar() as usize;
        let letra = self.sacar() as usize;
        let ady = self.sacar();
        let adx = self.sacar();
        for (codigo, dx, dy) in [(letra, 0.0, 0.0), (acento, adx, ady)] {
            let Some(&nombre) = ESTANDAR.get(codigo) else { continue };
            let Some(gid) = self.cff.de_nombre(nombre) else { continue };
            let cff = self.cff;
            let Some(c) = cff.glifos.en(&cff.datos, usize::from(gid)) else { continue };
            if self.abierto {
                camino.cerrar();
            }
            let ancho = self.ancho;
            (self.x, self.y, self.abierto, self.fin, self.ramas) = (dx, dy, false, false, 0);
            self.pila.clear();
            self.correr(c, camino, hondura + 5);
            self.ancho = ancho;
        }
    }

    fn de_dos(&mut self, op: u8, camino: &mut Camino) {
        match op {
            34 => {
                let p = core::mem::take(&mut self.pila);
                if let [a, b, c, d, e, f, g] = p[..] {
                    self.curva(camino, a, 0.0, b, c, d, 0.0);
                    self.curva(camino, e, 0.0, f, -c, g, 0.0);
                }
            }
            35 => {
                let p = core::mem::take(&mut self.pila);
                if p.len() >= 12 {
                    self.curva(camino, p[0], p[1], p[2], p[3], p[4], p[5]);
                    self.curva(camino, p[6], p[7], p[8], p[9], p[10], p[11]);
                }
            }
            36 => {
                let p = core::mem::take(&mut self.pila);
                if let [a, b, c, d, e, f, g, h, i] = p[..] {
                    self.curva(camino, a, b, c, d, e, 0.0);
                    self.curva(camino, f, 0.0, g, h, i, -(b + d + h));
                }
            }
            37 => {
                let p = core::mem::take(&mut self.pila);
                if p.len() >= 11 {
                    let dx = p[0] + p[2] + p[4] + p[6] + p[8];
                    let dy = p[1] + p[3] + p[5] + p[7] + p[9];
                    let (x0, y0) = (self.x, self.y);
                    self.curva(camino, p[0], p[1], p[2], p[3], p[4], p[5]);
                    let (cx, cy) = (self.x + p[6] + p[8], self.y + p[7] + p[9]);
                    let (fx, fy) = if absoluto(dx) > absoluto(dy) { (cx + p[10], y0) } else { (x0, cy + p[10]) };
                    let (ex, ey) = (fx - cx, fy - cy);
                    self.curva(camino, p[6], p[7], p[8], p[9], ex, ey);
                }
            }
            _ => {
                let binaria = |t: &mut Self, f: fn(f64, f64) -> f64| {
                    let b = t.sacar();
                    let a = t.sacar();
                    t.pila.push(f(a, b));
                };
                match op {
                    3 => binaria(self, |a, b| f64::from(u8::from(a != 0.0 && b != 0.0))),
                    4 => binaria(self, |a, b| f64::from(u8::from(a != 0.0 || b != 0.0))),
                    5 => {
                        let a = self.sacar();
                        self.pila.push(f64::from(u8::from(a == 0.0)));
                    }
                    9 => {
                        let a = self.sacar();
                        self.pila.push(absoluto(a));
                    }
                    10 => binaria(self, |a, b| a + b),
                    11 => binaria(self, |a, b| a - b),
                    12 => binaria(self, |a, b| if b == 0.0 { 0.0 } else { a / b }),
                    14 => {
                        let a = self.sacar();
                        self.pila.push(-a);
                    }
                    15 => binaria(self, |a, b| f64::from(u8::from(a == b))),
                    18 => {
                        self.sacar();
                    }
                    20 => {
                        let i = self.sacar() as usize;
                        let v = self.sacar();
                        if let Some(s) = self.guardados.get_mut(i) {
                            *s = v;
                        }
                    }
                    21 => {
                        let i = self.sacar() as usize;
                        self.pila.push(self.guardados.get(i).copied().unwrap_or(0.0));
                    }
                    22 => {
                        let v2 = self.sacar();
                        let v1 = self.sacar();
                        let s2 = self.sacar();
                        let s1 = self.sacar();
                        self.pila.push(if v1 <= v2 { s1 } else { s2 });
                    }
                    23 => self.pila.push(0.5),
                    24 => binaria(self, |a, b| a * b),
                    26 => {
                        let a = self.sacar();
                        self.pila.push(raiz(a));
                    }
                    27 => {
                        let a = self.sacar();
                        self.pila.push(a);
                        self.pila.push(a);
                    }
                    28 => {
                        let a = self.sacar();
                        let b = self.sacar();
                        self.pila.push(a);
                        self.pila.push(b);
                    }
                    29 => {
                        let i = self.sacar().max(0.0) as usize;
                        let v = self.pila.len().checked_sub(i + 1).and_then(|k| self.pila.get(k)).copied();
                        self.pila.push(v.unwrap_or(0.0));
                    }
                    30 => {
                        let j = piso(self.sacar()) as i64;
                        let n = self.sacar() as usize;
                        let largo = self.pila.len();
                        if n > 0 && n <= largo {
                            self.pila[largo - n..].rotate_right(j.rem_euclid(n as i64) as usize);
                        }
                    }
                    _ => self.pila.clear(),
                }
            }
        }
    }
}
