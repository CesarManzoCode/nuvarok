//! El texto de los metadatos de LVM2: secciones `nombre { … }` y valores
//! `clave = valor`. Se guarda entero como árbol, en el orden leído, y los
//! cambios se hacen sobre él: lo que esta pieza no entiende se conserva.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ErrorVolumenes;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    Numero(i64),
    Cadena(String),
    /// Cualquier otra palabra (coma flotante, por ejemplo), tal como vino.
    Otro(String),
    Lista(Vec<Valor>),
}

impl Valor {
    pub fn cadena(t: &str) -> Valor {
        Valor::Cadena(t.to_string())
    }

    pub fn lista_cadenas(v: &[&str]) -> Valor {
        Valor::Lista(v.iter().map(|t| Valor::cadena(t)).collect())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Nodo {
    Valor(Valor),
    Seccion(Seccion),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seccion {
    pub entradas: Vec<(String, Nodo)>,
}

impl Seccion {
    pub fn nueva() -> Seccion {
        Seccion::default()
    }

    pub fn nodo(&self, clave: &str) -> Option<&Nodo> {
        self.entradas.iter().find(|(c, _)| c == clave).map(|(_, n)| n)
    }

    pub fn seccion(&self, clave: &str) -> Option<&Seccion> {
        match self.nodo(clave) {
            Some(Nodo::Seccion(s)) => Some(s),
            _ => None,
        }
    }

    pub fn seccion_mut(&mut self, clave: &str) -> Option<&mut Seccion> {
        self.entradas.iter_mut().find(|(c, _)| c == clave).and_then(|(_, n)| match n {
            Nodo::Seccion(s) => Some(s),
            _ => None,
        })
    }

    pub fn numero(&self, clave: &str) -> Option<u64> {
        match self.nodo(clave) {
            Some(Nodo::Valor(Valor::Numero(n))) => u64::try_from(*n).ok(),
            _ => None,
        }
    }

    pub fn cadena(&self, clave: &str) -> Option<&str> {
        match self.nodo(clave) {
            Some(Nodo::Valor(Valor::Cadena(t))) => Some(t),
            _ => None,
        }
    }

    pub fn lista(&self, clave: &str) -> Option<&[Valor]> {
        match self.nodo(clave) {
            Some(Nodo::Valor(Valor::Lista(v))) => Some(v),
            _ => None,
        }
    }

    /// Si la lista de `clave` contiene la cadena `marca`.
    pub fn marcado(&self, clave: &str, marca: &str) -> bool {
        self.lista(clave).is_some_and(|l| l.iter().any(|v| matches!(v, Valor::Cadena(t) if t == marca)))
    }

    /// Cambia el valor de `clave` en su lugar, o lo agrega al final.
    pub fn poner(&mut self, clave: &str, nodo: Nodo) {
        match self.entradas.iter_mut().find(|(c, _)| c == clave) {
            Some((_, n)) => *n = nodo,
            None => self.entradas.push((clave.to_string(), nodo)),
        }
    }

    pub fn poner_numero(&mut self, clave: &str, n: u64) {
        self.poner(clave, Nodo::Valor(Valor::Numero(i64::try_from(n).unwrap_or(i64::MAX))));
    }

    pub fn poner_cadena(&mut self, clave: &str, t: &str) {
        self.poner(clave, Nodo::Valor(Valor::cadena(t)));
    }

    pub fn poner_lista(&mut self, clave: &str, v: Vec<Valor>) {
        self.poner(clave, Nodo::Valor(Valor::Lista(v)));
    }

    pub fn poner_seccion(&mut self, clave: &str, s: Seccion) {
        self.poner(clave, Nodo::Seccion(s));
    }

    pub fn quitar(&mut self, clave: &str) {
        self.entradas.retain(|(c, _)| c != clave);
    }

    pub fn secciones(&self) -> impl Iterator<Item = (&str, &Seccion)> {
        self.entradas.iter().filter_map(|(c, n)| match n {
            Nodo::Seccion(s) => Some((c.as_str(), s)),
            _ => None,
        })
    }
}

/// Lee el texto. Un byte cero lo termina.
pub fn leer(bytes: &[u8]) -> Result<Seccion, ErrorVolumenes> {
    let fin = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let mut l = Lector { t: &bytes[..fin], i: 0 };
    let s = l.seccion(0)?;
    Ok(s)
}

struct Lector<'a> {
    t: &'a [u8],
    i: usize,
}

fn es_palabra(b: u8) -> bool {
    !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'[' | b']' | b'=' | b',' | b'#' | b'"' | b'\'')
}

impl Lector<'_> {
    fn error(&self, que: &str) -> ErrorVolumenes {
        let linea = self.t[..self.i.min(self.t.len())].iter().filter(|b| **b == b'\n').count() + 1;
        ErrorVolumenes::Formato(format!("metadatos de texto, línea {}: {}", linea, que))
    }

    fn saltar(&mut self) {
        while let Some(&b) = self.t.get(self.i) {
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => self.i += 1,
                b'#' => {
                    while self.t.get(self.i).is_some_and(|b| *b != b'\n') {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn mira(&mut self) -> Option<u8> {
        self.saltar();
        self.t.get(self.i).copied()
    }

    fn palabra(&mut self) -> Result<String, ErrorVolumenes> {
        self.saltar();
        let desde = self.i;
        while self.t.get(self.i).is_some_and(|b| es_palabra(*b)) {
            self.i += 1;
        }
        if desde == self.i {
            return Err(self.error("se esperaba un nombre"));
        }
        Ok(String::from_utf8_lossy(&self.t[desde..self.i]).into_owned())
    }

    fn cadena(&mut self, comilla: u8) -> Result<String, ErrorVolumenes> {
        self.i += 1;
        let mut v: Vec<u8> = Vec::new();
        loop {
            let b = *self.t.get(self.i).ok_or_else(|| self.error("cadena sin cerrar"))?;
            self.i += 1;
            if b == comilla {
                break;
            }
            if b == b'\\' && comilla == b'"' {
                let c = *self.t.get(self.i).ok_or_else(|| self.error("cadena sin cerrar"))?;
                self.i += 1;
                v.push(c);
            } else {
                v.push(b);
            }
        }
        Ok(String::from_utf8_lossy(&v).into_owned())
    }

    fn valor(&mut self, hondo: u32) -> Result<Valor, ErrorVolumenes> {
        match self.mira() {
            Some(c @ (b'"' | b'\'')) => Ok(Valor::Cadena(self.cadena(c)?)),
            Some(b'[') => {
                if hondo > 8 {
                    return Err(self.error("listas demasiado anidadas"));
                }
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    match self.mira() {
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Valor::Lista(v));
                        }
                        Some(b',') => self.i += 1,
                        Some(_) => v.push(self.valor(hondo + 1)?),
                        None => return Err(self.error("lista sin cerrar")),
                    }
                }
            }
            _ => {
                let p = self.palabra()?;
                Ok(match p.parse::<i64>() {
                    Ok(n) => Valor::Numero(n),
                    Err(_) => Valor::Otro(p),
                })
            }
        }
    }

    fn seccion(&mut self, hondo: u32) -> Result<Seccion, ErrorVolumenes> {
        let mut s = Seccion::nueva();
        loop {
            match self.mira() {
                None if hondo == 0 => return Ok(s),
                None => return Err(self.error("sección sin cerrar")),
                Some(b'}') if hondo > 0 => {
                    self.i += 1;
                    return Ok(s);
                }
                _ => {}
            }
            let clave = self.palabra()?;
            match self.mira() {
                Some(b'{') => {
                    if hondo > 16 {
                        return Err(self.error("secciones demasiado anidadas"));
                    }
                    self.i += 1;
                    let hija = self.seccion(hondo + 1)?;
                    s.entradas.push((clave, Nodo::Seccion(hija)));
                }
                Some(b'=') => {
                    self.i += 1;
                    let v = self.valor(0)?;
                    s.entradas.push((clave, Nodo::Valor(v)));
                }
                _ => return Err(self.error("se esperaba «{» o «=»")),
            }
        }
    }
}

/// Escribe el árbol como texto.
pub fn escribir(s: &Seccion) -> String {
    let mut t = String::new();
    escribir_seccion(s, 0, &mut t);
    t
}

fn escribir_valor(v: &Valor, t: &mut String) {
    match v {
        Valor::Numero(n) => t.push_str(&n.to_string()),
        Valor::Otro(p) => t.push_str(p),
        Valor::Cadena(c) => {
            t.push('"');
            for ch in c.chars() {
                if ch == '"' || ch == '\\' {
                    t.push('\\');
                }
                t.push(ch);
            }
            t.push('"');
        }
        Valor::Lista(l) => {
            t.push('[');
            for (i, v) in l.iter().enumerate() {
                if i > 0 {
                    t.push_str(", ");
                }
                escribir_valor(v, t);
            }
            t.push(']');
        }
    }
}

fn escribir_seccion(s: &Seccion, hondo: usize, t: &mut String) {
    for (clave, nodo) in &s.entradas {
        for _ in 0..hondo {
            t.push('\t');
        }
        t.push_str(clave);
        match nodo {
            Nodo::Valor(v) => {
                t.push_str(" = ");
                escribir_valor(v, t);
                t.push('\n');
            }
            Nodo::Seccion(h) => {
                t.push_str(" {\n");
                escribir_seccion(h, hondo + 1, t);
                for _ in 0..hondo {
                    t.push('\t');
                }
                t.push_str("}\n");
            }
        }
    }
}
