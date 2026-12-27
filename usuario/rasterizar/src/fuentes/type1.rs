//! Fuentes Type 1 (Adobe Type 1 Font Format): la parte cifrada con `eexec`, sus
//! subrutinas y sus charstrings, como van en `FontFile` de PDF y en los
//! documentos PostScript.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::tablas::ESTANDAR;
use crate::camino::{Camino, Matriz};

/// El descifrado de Type 1: claves 55665 (`eexec`) y 4330 (charstrings).
pub fn descifrar(datos: &[u8], clave: u16, saltar: usize) -> Vec<u8> {
    let mut r = clave;
    let mut salida: Vec<u8> = datos
        .iter()
        .map(|&c| {
            let p = c ^ (r >> 8) as u8;
            r = u16::from(c).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
            p
        })
        .collect();
    salida.drain(..saltar.min(salida.len()));
    salida
}

pub struct Type1 {
    pub matriz: Matriz,
    /// La codificación propia: nombre por código.
    pub codificacion: Vec<String>,
    pub glifos: Vec<(String, Vec<u8>)>,
    pub subrutinas: Vec<Vec<u8>>,
}

fn buscar(d: &[u8], que: &[u8]) -> Option<usize> {
    d.windows(que.len()).position(|w| w == que)
}

fn es_blanco(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

/// Palabras separadas como en PostScript (sin cadenas ni comentarios, que aquí no
/// importan); devuelve la palabra y dónde acaba.
fn palabra(d: &[u8], mut i: usize) -> Option<(&[u8], usize)> {
    while i < d.len() && es_blanco(d[i]) {
        i += 1;
    }
    let inicio = i;
    if i >= d.len() {
        return None;
    }
    if matches!(d[i], b'[' | b']' | b'{' | b'}') {
        return Some((&d[i..i + 1], i + 1));
    }
    i += 1;
    while i < d.len() && !es_blanco(d[i]) && !matches!(d[i], b'[' | b']' | b'{' | b'}' | b'/' | b'(' | b')') {
        i += 1;
    }
    Some((&d[inicio..i], i))
}

fn numero(p: &[u8]) -> Option<f64> {
    core::str::from_utf8(p).ok()?.parse().ok()
}

/// Los bytes de un charstring: `n RD ` y `n` bytes. Devuelve dónde acaban.
fn binario(d: &[u8], i: usize) -> Option<(&[u8], usize)> {
    let (n, i) = palabra(d, i)?;
    let n = numero(n).filter(|&n| n >= 0.0 && n < 65536.0)? as usize;
    let (_, i) = palabra(d, i)?;
    // Un solo blanco separa el operador de los bytes.
    let desde = i + 1;
    Some((d.get(desde..desde + n)?, desde + n))
}

impl Type1 {
    /// `datos`: el programa de la fuente entero (en claro y cifrado).
    pub fn leer(datos: &[u8]) -> Option<Type1> {
        // Un PFB: segmentos con su cabecera de 6 bytes.
        let juntado;
        let datos = if datos.starts_with(&[0x80, 1]) {
            let mut v = Vec::new();
            let mut r = datos;
            while r.len() >= 6 && r[0] == 0x80 && r[1] != 3 {
                let n = u32::from_le_bytes([r[2], r[3], r[4], r[5]]) as usize;
                let trozo = r.get(6..6usize.saturating_add(n)).unwrap_or(&r[6..]);
                v.extend_from_slice(trozo);
                r = r.get(6usize.saturating_add(n)..).unwrap_or(&[]);
            }
            juntado = v;
            &juntado[..]
        } else {
            datos
        };
        let e = buscar(datos, b"eexec")?;
        let claro = &datos[..e];
        let mut i = e + 5;
        while i < datos.len() && es_blanco(datos[i]) {
            i += 1;
        }
        let cifrado = &datos[i..];
        let en_hexadecimal = cifrado.len() >= 4 && cifrado[..4].iter().all(u8::is_ascii_hexdigit);
        let binarios;
        let cifrado = if en_hexadecimal {
            binarios = crate::filtros::hexadecimal(cifrado, 8 << 20).ok()?;
            &binarios[..]
        } else {
            cifrado
        };
        let mut t = Type1 {
            matriz: Matriz::escala(0.001, 0.001),
            codificacion: alloc::vec![String::from(".notdef"); 256],
            glifos: Vec::new(),
            subrutinas: Vec::new(),
        };
        t.leer_claro(claro);
        t.leer_privado(&descifrar(cifrado, 55665, 4));
        (!t.glifos.is_empty()).then_some(t)
    }

    fn leer_claro(&mut self, d: &[u8]) {
        if let Some(i) = buscar(d, b"/FontMatrix") {
            let mut p = i + 11;
            let mut v = Vec::new();
            while v.len() < 6 {
                let Some((w, q)) = palabra(d, p) else { break };
                p = q;
                if let Some(n) = numero(w) {
                    v.push(n);
                } else if w != b"[" && w != b"{" {
                    break;
                }
            }
            if let [a, b, c, e, f, g] = v[..] {
                self.matriz = Matriz::nueva(a, b, c, e, f, g);
            }
        }
        let Some(i) = buscar(d, b"/Encoding") else { return };
        let mut p = i + 9;
        if palabra(d, p).is_some_and(|(w, _)| w == b"StandardEncoding") {
            self.codificacion = ESTANDAR.iter().map(|s| s.to_string()).collect();
            return;
        }
        // `dup código /nombre put`
        while let Some((w, q)) = palabra(d, p) {
            p = q;
            if w == b"readonly" || w == b"def" {
                break;
            }
            if w != b"dup" {
                continue;
            }
            let Some((c, q)) = palabra(d, p) else { break };
            let Some((n, q)) = palabra(d, q) else { break };
            p = q;
            if let (Some(c), Some(n)) = (numero(c), n.strip_prefix(b"/"))
                && (0.0..256.0).contains(&c)
            {
                self.codificacion[c as usize] = String::from_utf8_lossy(n).into_owned();
            }
        }
    }

    fn leer_privado(&mut self, d: &[u8]) {
        let saltar = buscar(d, b"/lenIV")
            .and_then(|i| palabra(d, i + 6))
            .and_then(|(w, _)| numero(w))
            .map_or(4, |n| n.clamp(0.0, 16.0) as usize);
        if let Some(i) = buscar(d, b"/Subrs") {
            let mut p = i + 6;
            let cuantas = palabra(d, p).and_then(|(w, _)| numero(w)).unwrap_or(0.0).clamp(0.0, 65536.0) as usize;
            self.subrutinas = alloc::vec![Vec::new(); cuantas];
            let mut vistas = 0;
            while vistas < cuantas {
                let Some((w, q)) = palabra(d, p) else { break };
                p = q;
                if w == b"ND" || w == b"|-" || w == b"/CharStrings" {
                    break;
                }
                if w != b"dup" {
                    continue;
                }
                let Some((n, q)) = palabra(d, p) else { break };
                let Some((bytes, q)) = binario(d, q) else { break };
                if let Some(n) = numero(n).filter(|&n| n >= 0.0 && (n as usize) < cuantas) {
                    self.subrutinas[n as usize] = descifrar(bytes, 4330, saltar);
                }
                p = q;
                vistas += 1;
            }
        }
        let Some(i) = buscar(d, b"/CharStrings") else { return };
        let mut p = i + 12;
        while let Some((w, q)) = palabra(d, p) {
            p = q;
            if w == b"end" {
                break;
            }
            let Some(nombre) = w.strip_prefix(b"/") else { continue };
            let Some((bytes, q)) = binario(d, p) else { break };
            self.glifos.push((String::from_utf8_lossy(nombre).into_owned(), descifrar(bytes, 4330, saltar)));
            p = q;
            if self.glifos.len() >= 65535 {
                break;
            }
        }
    }

    pub fn de_nombre(&self, nombre: &str) -> Option<usize> {
        self.glifos.iter().position(|(n, _)| n == nombre)
    }

    /// Traza el glifo (en cuadratines, llevado por `m`) y devuelve su avance.
    pub fn contorno(&self, glifo: usize, m: &Matriz, camino: &mut Camino) -> f64 {
        let mut t = Type1Maquina::nueva(self, self.matriz.luego(m));
        if let Some((_, c)) = self.glifos.get(glifo) {
            t.correr(c, camino, 0);
        }
        if t.abierto {
            camino.cerrar();
        }
        t.ancho * self.matriz.a
    }
}

struct Type1Maquina<'a> {
    fuente: &'a Type1,
    m: Matriz,
    pila: Vec<f64>,
    /// La pila de PostScript de `callothersubr` y `pop`.
    otra: Vec<f64>,
    x: f64,
    y: f64,
    lado: f64,
    ancho: f64,
    abierto: bool,
    flex: Option<Vec<(f64, f64)>>,
    pasos: u32,
    fin: bool,
}

impl<'a> Type1Maquina<'a> {
    fn nueva(fuente: &'a Type1, m: Matriz) -> Type1Maquina<'a> {
        Type1Maquina {
            fuente,
            m,
            pila: Vec::new(),
            otra: Vec::new(),
            x: 0.0,
            y: 0.0,
            lado: 0.0,
            ancho: 0.0,
            abierto: false,
            flex: None,
            pasos: 0,
            fin: false,
        }
    }

    fn mover(&mut self, camino: &mut Camino, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        // Dentro de un flex los movimientos solo marcan puntos.
        if self.flex.is_some() {
            return;
        }
        if self.abierto {
            camino.cerrar();
        }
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

    /// Los `N` argumentos del fondo de la pila.
    fn args<const N: usize>(&mut self) -> [f64; N] {
        let mut a = [0.0; N];
        for (i, v) in a.iter_mut().enumerate() {
            *v = self.pila.get(i).copied().unwrap_or(0.0);
        }
        self.pila.clear();
        a
    }

    fn correr(&mut self, c: &[u8], camino: &mut Camino, hondura: u32) {
        let mut i = 0;
        while i < c.len() && !self.fin {
            self.pasos += 1;
            if self.pasos > 100_000 || self.pila.len() > 64 {
                self.fin = true;
                return;
            }
            let b = c[i];
            i += 1;
            let byte = |i: usize| c.get(i).copied().unwrap_or(0);
            match b {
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
                    self.pila.push(f64::from(i32::from_be_bytes([byte(i), byte(i + 1), byte(i + 2), byte(i + 3)])));
                    i += 4;
                }
                13 => {
                    let [sbx, wx] = self.args();
                    (self.lado, self.ancho, self.x, self.y) = (sbx, wx, self.x + sbx, self.y);
                }
                9 => {
                    if self.abierto {
                        camino.cerrar();
                        self.abierto = false;
                    }
                    self.pila.clear();
                }
                21 => {
                    let [dx, dy] = self.args();
                    self.mover(camino, dx, dy);
                }
                22 => {
                    let [dx] = self.args();
                    self.mover(camino, dx, 0.0);
                }
                4 => {
                    let [dy] = self.args();
                    self.mover(camino, 0.0, dy);
                }
                5 => {
                    let [dx, dy] = self.args();
                    self.linea(camino, dx, dy);
                }
                6 => {
                    let [dx] = self.args();
                    self.linea(camino, dx, 0.0);
                }
                7 => {
                    let [dy] = self.args();
                    self.linea(camino, 0.0, dy);
                }
                8 => {
                    let [a, b, c, d, e, f] = self.args();
                    self.curva(camino, a, b, c, d, e, f);
                }
                30 => {
                    let [a, b, c, d] = self.args();
                    self.curva(camino, 0.0, a, b, c, d, 0.0);
                }
                31 => {
                    let [a, b, c, d] = self.args();
                    self.curva(camino, a, 0.0, b, c, 0.0, d);
                }
                1 | 3 => self.pila.clear(),
                10 => {
                    let n = self.pila.pop().unwrap_or(-1.0);
                    let fuente = self.fuente;
                    if hondura < 10
                        && n >= 0.0
                        && let Some(s) = fuente.subrutinas.get(n as usize)
                    {
                        self.correr(s, camino, hondura + 1);
                    }
                }
                11 => return,
                14 => self.fin = true,
                12 => {
                    let op = byte(i);
                    i += 1;
                    self.de_dos(op, camino, hondura);
                }
                _ => self.pila.clear(),
            }
        }
    }

    fn de_dos(&mut self, op: u8, camino: &mut Camino, hondura: u32) {
        match op {
            // dotsection, vstem3 y hstem3 son pistas.
            0..=2 => self.pila.clear(),
            6 => {
                let [asb, adx, ady, letra, acento] = self.args();
                if hondura > 4 {
                    return;
                }
                let lado = self.lado;
                for (codigo, dx, dy) in [(letra, 0.0, 0.0), (acento, lado + adx - asb, ady)] {
                    let Some(&nombre) = ESTANDAR.get(codigo.max(0.0) as usize) else { continue };
                    let fuente = self.fuente;
                    let Some(k) = fuente.de_nombre(nombre) else { continue };
                    if self.abierto {
                        camino.cerrar();
                    }
                    let ancho = self.ancho;
                    (self.x, self.y, self.abierto, self.fin) = (dx, dy, false, false);
                    self.pila.clear();
                    self.correr(&fuente.glifos[k].1, camino, hondura + 5);
                    self.ancho = ancho;
                }
                self.fin = true;
            }
            7 => {
                let [sbx, sby, wx, _] = self.args();
                self.lado = sbx;
                self.ancho = wx;
                self.x += sbx;
                self.y += sby;
            }
            12 => {
                let b = self.pila.pop().unwrap_or(1.0);
                let a = self.pila.pop().unwrap_or(0.0);
                self.pila.push(if b == 0.0 { 0.0 } else { a / b });
            }
            16 => {
                let cual = self.pila.pop().unwrap_or(-1.0) as i64;
                let n = self.pila.pop().unwrap_or(0.0).max(0.0) as usize;
                let desde = self.pila.len().saturating_sub(n);
                let args: Vec<f64> = self.pila.drain(desde..).collect();
                match cual {
                    // Flex: empieza, apunta un punto, acaba.
                    1 => self.flex = Some(Vec::new()),
                    2 => {
                        let p = (self.x, self.y);
                        if let Some(f) = &mut self.flex
                            && f.len() < 16
                        {
                            f.push(p);
                        }
                    }
                    0 => {
                        if let Some(f) = self.flex.take()
                            && f.len() >= 7
                        {
                            for k in [1, 4] {
                                let p1 = self.m.aplicar(f[k].0, f[k].1);
                                let p2 = self.m.aplicar(f[k + 1].0, f[k + 1].1);
                                let p3 = self.m.aplicar(f[k + 2].0, f[k + 2].1);
                                camino.curva(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
                            }
                            (self.x, self.y) = f[6];
                        }
                        // Los `pop pop setcurrentpoint` que siguen.
                        self.otra = alloc::vec![args.get(2).copied().unwrap_or(0.0), args.get(1).copied().unwrap_or(0.0)];
                    }
                    // Cambio de pistas y los demás: lo que entró vuelve por `pop`.
                    _ => self.otra = args.into_iter().rev().collect(),
                }
            }
            17 => {
                let v = self.otra.pop().unwrap_or(0.0);
                self.pila.push(v);
            }
            33 => {
                let [x, y] = self.args();
                (self.x, self.y) = (x, y);
            }
            _ => self.pila.clear(),
        }
    }
}
