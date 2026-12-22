//! El JSON justo para la cabecera LUKS2: se lee entero a un árbol que conserva
//! el orden y lo que no se entiende, se cambia y se vuelve a escribir.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Anidamiento más profundo que se acepta.
const HONDURA: u32 = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Valor {
    Nulo,
    Logico(bool),
    /// El número tal como está escrito.
    Numero(String),
    Texto(String),
    Lista(Vec<Valor>),
    Objeto(Vec<(String, Valor)>),
}

impl Valor {
    pub(crate) fn texto(s: impl Into<String>) -> Valor {
        Valor::Texto(s.into())
    }

    pub(crate) fn numero(n: u64) -> Valor {
        Valor::Numero(n.to_string())
    }

    pub(crate) fn objeto<const N: usize>(campos: [(&str, Valor); N]) -> Valor {
        Valor::Objeto(campos.into_iter().map(|(k, v)| (String::from(k), v)).collect())
    }

    pub(crate) fn campo(&self, nombre: &str) -> Option<&Valor> {
        self.campos().iter().find(|(k, _)| k == nombre).map(|(_, v)| v)
    }

    pub(crate) fn campo_mut(&mut self, nombre: &str) -> Option<&mut Valor> {
        match self {
            Valor::Objeto(c) => c.iter_mut().find(|(k, _)| k == nombre).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Los campos de un objeto (nada si no lo es).
    pub(crate) fn campos(&self) -> &[(String, Valor)] {
        match self {
            Valor::Objeto(c) => c,
            _ => &[],
        }
    }

    pub(crate) fn poner(&mut self, nombre: &str, valor: Valor) {
        if let Valor::Objeto(c) = self {
            match c.iter_mut().find(|(k, _)| k == nombre) {
                Some(par) => par.1 = valor,
                None => c.push((String::from(nombre), valor)),
            }
        }
    }

    pub(crate) fn quitar(&mut self, nombre: &str) {
        if let Valor::Objeto(c) = self {
            c.retain(|(k, _)| k != nombre);
        }
    }

    pub(crate) fn elementos(&self) -> &[Valor] {
        match self {
            Valor::Lista(l) => l,
            _ => &[],
        }
    }

    pub(crate) fn como_texto(&self) -> Option<&str> {
        match self {
            Valor::Texto(s) => Some(s),
            _ => None,
        }
    }

    /// Un número, escrito como número o como texto (LUKS2 guarda así los de
    /// 64 bits).
    pub(crate) fn como_u64(&self) -> Option<u64> {
        match self {
            Valor::Numero(s) | Valor::Texto(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub(crate) fn escribir(&self, s: &mut String) {
        match self {
            Valor::Nulo => s.push_str("null"),
            Valor::Logico(b) => s.push_str(if *b { "true" } else { "false" }),
            Valor::Numero(n) => s.push_str(n),
            Valor::Texto(t) => escribir_texto(t, s),
            Valor::Lista(l) => {
                s.push('[');
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    v.escribir(s);
                }
                s.push(']');
            }
            Valor::Objeto(c) => {
                s.push('{');
                for (i, (k, v)) in c.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    escribir_texto(k, s);
                    s.push(':');
                    v.escribir(s);
                }
                s.push('}');
            }
        }
    }
}

fn escribir_texto(t: &str, s: &mut String) {
    s.push('"');
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            c if u32::from(c) < 0x20 => s.push_str(&alloc::format!("\\u{:04x}", u32::from(c))),
            c => s.push(c),
        }
    }
    s.push('"');
}

struct Lector<'a> {
    b: &'a [u8],
    i: usize,
}

impl Lector<'_> {
    fn ver(&mut self) -> Option<u8> {
        while self.b.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
        self.b.get(self.i).copied()
    }

    fn pasar(&mut self, c: u8) -> Option<()> {
        if self.ver()? != c {
            return None;
        }
        self.i += 1;
        Some(())
    }

    fn hex4(&mut self) -> Option<u32> {
        let t = self.b.get(self.i..self.i + 4)?;
        self.i += 4;
        u32::from_str_radix(core::str::from_utf8(t).ok()?, 16).ok()
    }

    fn texto(&mut self) -> Option<String> {
        self.pasar(b'"')?;
        let mut v = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(v).ok(),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'"' | b'\\' | b'/' => v.push(e),
                        b'b' => v.push(8),
                        b'f' => v.push(12),
                        b'n' => v.push(b'\n'),
                        b'r' => v.push(b'\r'),
                        b't' => v.push(b'\t'),
                        b'u' => {
                            let mut n = self.hex4()?;
                            if (0xd800..0xdc00).contains(&n) {
                                if self.b.get(self.i..self.i + 2)? != b"\\u" {
                                    return None;
                                }
                                self.i += 2;
                                let bajo = self.hex4()?.checked_sub(0xdc00).filter(|x| *x < 0x400)?;
                                n = 0x10000 + ((n - 0xd800) << 10) + bajo;
                            }
                            let mut t = [0u8; 4];
                            v.extend_from_slice(char::from_u32(n)?.encode_utf8(&mut t).as_bytes());
                        }
                        _ => return None,
                    }
                }
                c => v.push(c),
            }
        }
    }

    fn valor(&mut self, hondura: u32) -> Option<Valor> {
        if hondura > HONDURA {
            return None;
        }
        match self.ver()? {
            b'"' => self.texto().map(Valor::Texto),
            b'{' => {
                self.i += 1;
                let mut campos = Vec::new();
                if self.ver()? == b'}' {
                    self.i += 1;
                    return Some(Valor::Objeto(campos));
                }
                loop {
                    let k = self.texto()?;
                    self.pasar(b':')?;
                    campos.push((k, self.valor(hondura + 1)?));
                    if self.pasar(b',').is_none() {
                        self.pasar(b'}')?;
                        return Some(Valor::Objeto(campos));
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut lista = Vec::new();
                if self.ver()? == b']' {
                    self.i += 1;
                    return Some(Valor::Lista(lista));
                }
                loop {
                    lista.push(self.valor(hondura + 1)?);
                    if self.pasar(b',').is_none() {
                        self.pasar(b']')?;
                        return Some(Valor::Lista(lista));
                    }
                }
            }
            _ => {
                let desde = self.i;
                while self.b.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'+' | b'.')) {
                    self.i += 1;
                }
                match &self.b[desde..self.i] {
                    b"null" => Some(Valor::Nulo),
                    b"true" => Some(Valor::Logico(true)),
                    b"false" => Some(Valor::Logico(false)),
                    n if n.first().is_some_and(|c| *c == b'-' || c.is_ascii_digit()) => {
                        String::from_utf8(n.to_vec()).ok().map(Valor::Numero)
                    }
                    _ => None,
                }
            }
        }
    }
}

/// El valor que forma todo `texto`.
pub(crate) fn leer(texto: &[u8]) -> Option<Valor> {
    let mut l = Lector { b: texto, i: 0 };
    let v = l.valor(0)?;
    l.ver().is_none().then_some(v)
}
