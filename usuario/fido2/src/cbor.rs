//! El CBOR de CTAP2 (RFC 8949, en su forma canónica): enteros, bytes, textos,
//! listas, mapas, booleanos y nulo, con largos definidos.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

const PROFUNDIDAD: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    Entero(i64),
    Bytes(Vec<u8>),
    Texto(String),
    Lista(Vec<Valor>),
    /// En el orden en que se escriben: CTAP pide el canónico, y quien arma el
    /// mapa lo respeta.
    Mapa(Vec<(Valor, Valor)>),
    Logico(bool),
    Nulo,
}

impl Valor {
    pub fn texto(t: &str) -> Valor {
        Valor::Texto(String::from(t))
    }

    pub fn bytes(b: &[u8]) -> Valor {
        Valor::Bytes(b.to_vec())
    }

    /// El valor de una clave entera de un mapa.
    pub fn clave(&self, k: i64) -> Option<&Valor> {
        self.mapa()?.iter().find(|(c, _)| *c == Valor::Entero(k)).map(|(_, v)| v)
    }

    /// El valor de una clave de texto de un mapa.
    pub fn campo(&self, k: &str) -> Option<&Valor> {
        self.mapa()?.iter().find(|(c, _)| c.como_texto() == Some(k)).map(|(_, v)| v)
    }

    pub fn mapa(&self) -> Option<&[(Valor, Valor)]> {
        match self {
            Valor::Mapa(m) => Some(m),
            _ => None,
        }
    }

    pub fn lista(&self) -> Option<&[Valor]> {
        match self {
            Valor::Lista(l) => Some(l),
            _ => None,
        }
    }

    pub fn entero(&self) -> Option<i64> {
        match self {
            Valor::Entero(n) => Some(*n),
            _ => None,
        }
    }

    pub fn como_bytes(&self) -> Option<&[u8]> {
        match self {
            Valor::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn como_texto(&self) -> Option<&str> {
        match self {
            Valor::Texto(t) => Some(t),
            _ => None,
        }
    }

    pub fn logico(&self) -> Option<bool> {
        match self {
            Valor::Logico(b) => Some(*b),
            _ => None,
        }
    }

    pub fn codificar(&self) -> Vec<u8> {
        let mut s = Vec::new();
        self.escribir(&mut s);
        s
    }

    fn escribir(&self, s: &mut Vec<u8>) {
        match self {
            Valor::Entero(n) if *n >= 0 => cabeza(s, 0, *n as u64),
            Valor::Entero(n) => cabeza(s, 1, (-1 - *n) as u64),
            Valor::Bytes(b) => {
                cabeza(s, 2, b.len() as u64);
                s.extend_from_slice(b);
            }
            Valor::Texto(t) => {
                cabeza(s, 3, t.len() as u64);
                s.extend_from_slice(t.as_bytes());
            }
            Valor::Lista(l) => {
                cabeza(s, 4, l.len() as u64);
                l.iter().for_each(|v| v.escribir(s));
            }
            Valor::Mapa(m) => {
                cabeza(s, 5, m.len() as u64);
                for (k, v) in m {
                    k.escribir(s);
                    v.escribir(s);
                }
            }
            Valor::Logico(b) => s.push(if *b { 0xf5 } else { 0xf4 }),
            Valor::Nulo => s.push(0xf6),
        }
    }
}

fn cabeza(s: &mut Vec<u8>, tipo: u8, n: u64) {
    let t = tipo << 5;
    match n {
        0..=23 => s.push(t | n as u8),
        24..=0xff => s.extend_from_slice(&[t | 24, n as u8]),
        0x100..=0xffff => {
            s.push(t | 25);
            s.extend_from_slice(&(n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            s.push(t | 26);
            s.extend_from_slice(&(n as u32).to_be_bytes());
        }
        _ => {
            s.push(t | 27);
            s.extend_from_slice(&n.to_be_bytes());
        }
    }
}

fn roto() -> Fallo {
    Fallo::protocolo("CBOR mal formado")
}

/// El primer valor de `b` y cuántos bytes ocupa.
pub fn leer(b: &[u8]) -> Result<(Valor, usize), Fallo> {
    let mut pos = 0;
    let v = uno(b, &mut pos, 0)?;
    Ok((v, pos))
}

fn tomar<'a>(b: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], Fallo> {
    let fin = pos.checked_add(n).ok_or_else(roto)?;
    let t = b.get(*pos..fin).ok_or_else(roto)?;
    *pos = fin;
    Ok(t)
}

fn uno(b: &[u8], pos: &mut usize, hondo: usize) -> Result<Valor, Fallo> {
    if hondo > PROFUNDIDAD {
        return Err(roto());
    }
    let inicial = tomar(b, pos, 1)?[0];
    let (tipo, extra) = (inicial >> 5, inicial & 0x1f);
    let n = match extra {
        0..=23 => u64::from(extra),
        24..=27 => tomar(b, pos, 1 << (extra - 24))?.iter().fold(0, |v, &x| v << 8 | u64::from(x)),
        _ => return Err(roto()),
    };
    // Ningún largo ni cuenta puede pasar de los bytes que quedan.
    let largo = || usize::try_from(n).ok().filter(|&l| l <= b.len()).ok_or_else(roto);
    Ok(match tipo {
        0 => Valor::Entero(i64::try_from(n).map_err(|_| roto())?),
        1 => Valor::Entero(-1 - i64::try_from(n).map_err(|_| roto())?),
        2 => Valor::Bytes(tomar(b, pos, largo()?)?.to_vec()),
        3 => Valor::Texto(String::from_utf8_lossy(tomar(b, pos, largo()?)?).into_owned()),
        4 => {
            let mut l = Vec::new();
            for _ in 0..largo()? {
                l.push(uno(b, pos, hondo + 1)?);
            }
            Valor::Lista(l)
        }
        5 => {
            let mut m = Vec::new();
            for _ in 0..largo()? {
                let k = uno(b, pos, hondo + 1)?;
                m.push((k, uno(b, pos, hondo + 1)?));
            }
            Valor::Mapa(m)
        }
        7 => match extra {
            20 => Valor::Logico(false),
            21 => Valor::Logico(true),
            22 | 23 => Valor::Nulo,
            _ => return Err(roto()),
        },
        _ => return Err(roto()),
    })
}
