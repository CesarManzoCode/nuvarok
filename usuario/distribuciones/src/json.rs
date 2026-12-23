//! Lo justo de JSON para los índices y manifiestos de una imagen OCI.

use alloc::string::String;
use alloc::vec::Vec;

const MAX_HONDO: u32 = 32;

pub enum Valor {
    Texto(String),
    Lista(Vec<Valor>),
    Objeto(Vec<(String, Valor)>),
    /// Números, booleanos y `null`, que aquí no se usan.
    Otro,
}

impl Valor {
    pub fn campo(&self, nombre: &str) -> Option<&Valor> {
        match self {
            Valor::Objeto(c) => c.iter().find(|x| x.0 == nombre).map(|x| &x.1),
            _ => None,
        }
    }

    pub fn texto(&self, nombre: &str) -> Option<&str> {
        match self.campo(nombre)? {
            Valor::Texto(t) => Some(t),
            _ => None,
        }
    }

    pub fn lista(&self, nombre: &str) -> &[Valor] {
        match self.campo(nombre) {
            Some(Valor::Lista(l)) => l,
            _ => &[],
        }
    }
}

struct Lector<'a>(core::str::Chars<'a>);

impl Lector<'_> {
    fn ver(&mut self) -> Option<char> {
        loop {
            let c = self.0.clone().next()?;
            if !c.is_ascii_whitespace() {
                return Some(c);
            }
            self.0.next();
        }
    }

    fn comer(&mut self, c: char) -> Option<()> {
        (self.ver()? == c).then(|| {
            self.0.next();
        })
    }

    fn texto(&mut self) -> Option<String> {
        self.comer('"')?;
        let mut t = String::new();
        loop {
            match self.0.next()? {
                '"' => return Some(t),
                '\\' => t.push(match self.0.next()? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' => {
                        let mut n = 0;
                        for _ in 0..4 {
                            n = n * 16 + self.0.next()?.to_digit(16)?;
                        }
                        char::from_u32(n).unwrap_or('\u{fffd}')
                    }
                    otro => otro,
                }),
                c => t.push(c),
            }
        }
    }

    fn valor(&mut self, hondo: u32) -> Option<Valor> {
        if hondo > MAX_HONDO {
            return None;
        }
        match self.ver()? {
            '"' => self.texto().map(Valor::Texto),
            '[' => {
                self.0.next();
                let mut l = Vec::new();
                while self.comer(']').is_none() {
                    if !l.is_empty() {
                        self.comer(',')?;
                    }
                    l.push(self.valor(hondo + 1)?);
                }
                Some(Valor::Lista(l))
            }
            '{' => {
                self.0.next();
                let mut c = Vec::new();
                while self.comer('}').is_none() {
                    if !c.is_empty() {
                        self.comer(',')?;
                    }
                    let nombre = self.texto()?;
                    self.comer(':')?;
                    c.push((nombre, self.valor(hondo + 1)?));
                }
                Some(Valor::Objeto(c))
            }
            _ => {
                let mut n = 0;
                while self.0.clone().next().is_some_and(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
                    self.0.next();
                    n += 1;
                }
                (n > 0).then_some(Valor::Otro)
            }
        }
    }
}

pub fn leer(datos: &[u8]) -> Option<Valor> {
    Lector(core::str::from_utf8(datos).ok()?.chars()).valor(0)
}
