//! Las expresiones de los widgets, el bloqueo y el cálculo del lanzador:
//! aritmética, comparación, condición, texto y JSON, con largo y hondura
//! acotados. Un texto lleva expresiones entre llaves; `{{` es una llave.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const LARGO: usize = 2048;
const HONDO: u32 = 32;
/// Elementos de una lista o un objeto JSON, y bytes de un texto armado.
const ELEMENTOS: usize = 512;
const TEXTO: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Valor {
    #[default]
    Nulo,
    Si(bool),
    Num(f64),
    Texto(String),
    Lista(Vec<Valor>),
    Mapa(Vec<(String, Valor)>),
}

fn entera(n: f64) -> f64 {
    if !(-9.0e15..=9.0e15).contains(&n) {
        return n;
    }
    n as i64 as f64
}

fn piso(n: f64) -> f64 {
    let t = entera(n);
    if t > n { t - 1.0 } else { t }
}

fn redondear(n: f64) -> f64 {
    piso(n + 0.5)
}

fn numero_escrito(n: f64) -> String {
    if !n.is_finite() {
        return String::from("?");
    }
    if n == entera(n) && (-9.0e15..=9.0e15).contains(&n) {
        return format!("{}", n as i64);
    }
    let t = format!("{:.3}", n);
    String::from(t.trim_end_matches('0').trim_end_matches('.'))
}

impl Valor {
    pub fn texto(&self) -> String {
        match self {
            Valor::Nulo => String::new(),
            Valor::Si(b) => String::from(if *b { "si" } else { "no" }),
            Valor::Num(n) => numero_escrito(*n),
            Valor::Texto(t) => t.clone(),
            Valor::Lista(l) => l.iter().map(Valor::texto).collect::<Vec<_>>().join(","),
            Valor::Mapa(m) => m.iter().map(|(k, v)| format!("{}={}", k, v.texto())).collect::<Vec<_>>().join(","),
        }
    }

    pub fn numero(&self) -> f64 {
        match self {
            Valor::Si(b) => f64::from(u8::from(*b)),
            Valor::Num(n) => *n,
            Valor::Texto(t) => t.trim().parse().unwrap_or(0.0),
            Valor::Lista(l) => l.len() as f64,
            _ => 0.0,
        }
    }

    pub fn cierto(&self) -> bool {
        match self {
            Valor::Nulo => false,
            Valor::Si(b) => *b,
            Valor::Num(n) => *n != 0.0,
            Valor::Texto(t) => !matches!(t.trim(), "" | "no" | "false" | "0"),
            Valor::Lista(l) => !l.is_empty(),
            Valor::Mapa(m) => !m.is_empty(),
        }
    }

    /// Los elementos para repetir: una lista, o un texto JSON o separado por
    /// comas o renglones.
    pub fn elementos(&self) -> Vec<Valor> {
        match self {
            Valor::Lista(l) => l.clone(),
            Valor::Mapa(m) => m.iter().map(|x| x.1.clone()).collect(),
            Valor::Texto(t) => match json(t) {
                Some(v @ (Valor::Lista(_) | Valor::Mapa(_))) => v.elementos(),
                _ => t.split(['\n', ',']).map(str::trim).filter(|x| !x.is_empty()).take(ELEMENTOS).map(|x| Valor::Texto(x.to_string())).collect(),
            },
            Valor::Nulo => Vec::new(),
            otro => alloc::vec![otro.clone()],
        }
    }

    fn campo(&self, clave: &Valor) -> Valor {
        let dentro;
        let v = match self {
            Valor::Texto(t) => match json(t) {
                Some(j) => {
                    dentro = j;
                    &dentro
                }
                None => return Valor::Nulo,
            },
            otro => otro,
        };
        match v {
            Valor::Mapa(m) => {
                let k = clave.texto();
                m.iter().find(|x| x.0 == k).map_or(Valor::Nulo, |x| x.1.clone())
            }
            Valor::Lista(l) => {
                let n = clave.numero();
                if n < 0.0 { Valor::Nulo } else { l.get(n as usize).cloned().unwrap_or_default() }
            }
            _ => Valor::Nulo,
        }
    }
}

/// Un JSON entero; `None` si no lo es.
pub fn json(texto: &str) -> Option<Valor> {
    let t = texto.trim();
    if t.len() > TEXTO || !t.starts_with(['{', '[', '"']) {
        return None;
    }
    let mut a = Analisis { c: t.chars().collect(), i: 0, variables: &|_| None, hondo: 0 };
    let v = a.de_json()?;
    a.blancos();
    (a.i == a.c.len()).then_some(v)
}

struct Analisis<'a> {
    c: Vec<char>,
    i: usize,
    variables: &'a dyn Fn(&str) -> Option<Valor>,
    hondo: u32,
}

impl Analisis<'_> {
    fn blancos(&mut self) {
        while self.c.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    fn ver(&mut self) -> Option<char> {
        self.blancos();
        self.c.get(self.i).copied()
    }

    fn tomar(&mut self, signo: &str) -> bool {
        self.blancos();
        let n = signo.chars().count();
        if self.c.get(self.i..self.i + n).is_some_and(|x| x.iter().copied().eq(signo.chars())) {
            self.i += n;
            return true;
        }
        false
    }

    fn comillas(&mut self) -> Option<String> {
        let fin = self.ver()?;
        self.i += 1;
        let mut s = String::new();
        loop {
            let c = *self.c.get(self.i)?;
            self.i += 1;
            match c {
                '\\' => {
                    let e = *self.c.get(self.i)?;
                    self.i += 1;
                    match e {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'u' => {
                            let hex: String = self.c.get(self.i..self.i + 4)?.iter().collect();
                            self.i += 4;
                            s.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('?'));
                        }
                        otro => s.push(otro),
                    }
                }
                c if c == fin => return Some(s),
                c => s.push(c),
            }
        }
    }

    fn palabra(&mut self) -> String {
        self.blancos();
        let mut s = String::new();
        while let Some(&c) = self.c.get(self.i) {
            if !(c.is_alphanumeric() || c == '_') {
                break;
            }
            s.push(c);
            self.i += 1;
        }
        s
    }

    fn cifras(&mut self) -> Option<f64> {
        self.blancos();
        let desde = self.i;
        if self.c.get(self.i) == Some(&'-') {
            self.i += 1;
        }
        while self.c.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
            self.i += 1;
        }
        if self.c.get(self.i).is_some_and(|c| matches!(c, 'e' | 'E')) {
            self.i += 1;
            while self.c.get(self.i).is_some_and(|c| c.is_ascii_digit() || matches!(c, '+' | '-')) {
                self.i += 1;
            }
        }
        self.c[desde..self.i].iter().collect::<String>().parse().ok()
    }

    fn de_json(&mut self) -> Option<Valor> {
        self.hondo += 1;
        if self.hondo > HONDO {
            return None;
        }
        let v = match self.ver()? {
            '"' => Valor::Texto(self.comillas()?),
            '[' => {
                self.i += 1;
                let mut l = Vec::new();
                while !self.tomar("]") {
                    let x = self.de_json()?;
                    if l.len() < ELEMENTOS {
                        l.push(x);
                    }
                    self.tomar(",");
                }
                Valor::Lista(l)
            }
            '{' => {
                self.i += 1;
                let mut m = Vec::new();
                while !self.tomar("}") {
                    if self.ver()? != '"' {
                        return None;
                    }
                    let k = self.comillas()?;
                    if !self.tomar(":") {
                        return None;
                    }
                    let x = self.de_json()?;
                    if m.len() < ELEMENTOS {
                        m.push((k, x));
                    }
                    self.tomar(",");
                }
                Valor::Mapa(m)
            }
            c if c == '-' || c.is_ascii_digit() => Valor::Num(self.cifras()?),
            _ => match self.palabra().as_str() {
                "true" => Valor::Si(true),
                "false" => Valor::Si(false),
                "null" => Valor::Nulo,
                _ => return None,
            },
        };
        self.hondo -= 1;
        Some(v)
    }

    fn condicion(&mut self) -> Option<Valor> {
        self.hondo += 1;
        if self.hondo > HONDO {
            return None;
        }
        let mut v = self.binaria(0)?;
        if self.tomar("?:") {
            let otro = self.condicion()?;
            if !v.cierto() {
                v = otro;
            }
        } else if self.tomar("?") {
            let si = self.condicion()?;
            if !self.tomar(":") {
                return None;
            }
            let no = self.condicion()?;
            v = if v.cierto() { si } else { no };
        }
        self.hondo -= 1;
        Some(v)
    }

    /// Los operadores de cada nivel, del que liga menos al que liga más.
    fn binaria(&mut self, nivel: usize) -> Option<Valor> {
        const NIVELES: [&[&str]; 5] = [&["||"], &["&&"], &["==", "!=", "<=", ">=", "<", ">"], &["+", "-"], &["*", "/", "%"]];
        let Some(signos) = NIVELES.get(nivel) else { return self.unaria() };
        let mut a = self.binaria(nivel + 1)?;
        for _ in 0..256 {
            let Some(s) = signos.iter().find(|s| self.tomar(s)) else { break };
            let b = self.binaria(nivel + 1)?;
            let textos = || matches!(a, Valor::Texto(_)) || matches!(b, Valor::Texto(_));
            let son_numeros = |v: &Valor| !matches!(v, Valor::Texto(t) if t.trim().parse::<f64>().is_err());
            let (x, y) = (a.numero(), b.numero());
            let igual = || if son_numeros(&a) && son_numeros(&b) { x == y } else { a.texto() == b.texto() };
            let menor = || if son_numeros(&a) && son_numeros(&b) { x < y } else { a.texto() < b.texto() };
            a = match *s {
                "||" => Valor::Si(a.cierto() || b.cierto()),
                "&&" => Valor::Si(a.cierto() && b.cierto()),
                "==" => Valor::Si(igual()),
                "!=" => Valor::Si(!igual()),
                "<" => Valor::Si(menor()),
                ">" => Valor::Si(!menor() && !igual()),
                "<=" => Valor::Si(menor() || igual()),
                ">=" => Valor::Si(!menor()),
                "+" if textos() && !(son_numeros(&a) && son_numeros(&b)) => {
                    let mut t = a.texto();
                    t.push_str(&b.texto());
                    if t.len() > TEXTO {
                        return None;
                    }
                    Valor::Texto(t)
                }
                "+" => Valor::Num(x + y),
                "-" => Valor::Num(x - y),
                "*" => Valor::Num(x * y),
                "/" => {
                    if y == 0.0 {
                        Valor::Nulo
                    } else {
                        Valor::Num(x / y)
                    }
                }
                _ => {
                    if y == 0.0 {
                        Valor::Nulo
                    } else {
                        Valor::Num(x % y)
                    }
                }
            };
        }
        Some(a)
    }

    fn unaria(&mut self) -> Option<Valor> {
        self.hondo += 1;
        if self.hondo > HONDO {
            return None;
        }
        let v = if self.tomar("!") {
            Valor::Si(!self.unaria()?.cierto())
        } else if self.tomar("-") {
            Valor::Num(-self.unaria()?.numero())
        } else {
            self.sufijos()?
        };
        self.hondo -= 1;
        Some(v)
    }

    fn sufijos(&mut self) -> Option<Valor> {
        let mut v = self.primaria()?;
        for _ in 0..64 {
            if self.tomar(".") || self.tomar("?.") {
                let k = self.palabra();
                if k.is_empty() {
                    return None;
                }
                v = v.campo(&Valor::Texto(k));
            } else if self.tomar("[") {
                let k = self.condicion()?;
                if !self.tomar("]") {
                    return None;
                }
                v = v.campo(&k);
            } else {
                break;
            }
        }
        Some(v)
    }

    fn primaria(&mut self) -> Option<Valor> {
        let c = self.ver()?;
        if c == '(' {
            self.i += 1;
            let v = self.condicion()?;
            return self.tomar(")").then_some(v);
        }
        if c == '"' || c == '\'' {
            return self.comillas().map(Valor::Texto);
        }
        if c.is_ascii_digit() {
            return self.cifras().map(Valor::Num);
        }
        let nombre = self.palabra();
        if nombre.is_empty() {
            return None;
        }
        if self.tomar("(") {
            let mut a = Vec::new();
            while !self.tomar(")") {
                if a.len() >= 8 {
                    return None;
                }
                a.push(self.condicion()?);
                self.tomar(",");
            }
            return funcion(&nombre, &a);
        }
        Some(match nombre.as_str() {
            "si" | "true" => Valor::Si(true),
            "no" | "false" => Valor::Si(false),
            "nulo" | "null" => Valor::Nulo,
            _ => (self.variables)(&nombre).unwrap_or_default(),
        })
    }
}

/// `1.5 MiB`.
pub fn bytes(n: f64) -> String {
    const UNIDADES: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let (mut v, mut i) = (n, 0);
    while (v >= 1024.0 || v <= -1024.0) && i < UNIDADES.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{} {}", numero_escrito(redondear(v * 10.0) / 10.0), UNIDADES[i])
}

fn funcion(nombre: &str, a: &[Valor]) -> Option<Valor> {
    let n = |i: usize| a.get(i).map_or(0.0, Valor::numero);
    let t = |i: usize| a.get(i).map_or_else(String::new, Valor::texto);
    let potencia = |b: f64, e: f64| (0..(e.clamp(0.0, 64.0) as u32)).fold(1.0, |x, _| x * b);
    Some(match nombre {
        "redondear" | "round" => {
            let p = potencia(10.0, n(1));
            Valor::Num(redondear(n(0) * p) / p)
        }
        "piso" | "floor" => Valor::Num(piso(n(0))),
        "techo" | "ceil" => Valor::Num(-piso(-n(0))),
        "min" => Valor::Num(n(0).min(n(1))),
        "max" => Valor::Num(n(0).max(n(1))),
        "potencia" => Valor::Num(potencia(n(0), n(1))),
        "raiz" => {
            let x = n(0).max(0.0);
            let mut r = x.max(1.0);
            (0..64).for_each(|_| r = (r + x / r) / 2.0);
            Valor::Num(if x == 0.0 { 0.0 } else { r })
        }
        "longitud" => match a.first() {
            Some(Valor::Lista(l)) => Valor::Num(l.len() as f64),
            Some(Valor::Mapa(m)) => Valor::Num(m.len() as f64),
            _ => Valor::Num(t(0).chars().count() as f64),
        },
        "sub" => Valor::Texto(t(0).chars().skip(n(1).max(0.0) as usize).take(a.get(2).map_or(TEXTO, |v| v.numero().max(0.0) as usize)).collect()),
        "mayusculas" => Valor::Texto(t(0).to_uppercase()),
        "minusculas" => Valor::Texto(t(0).to_lowercase()),
        "recortar" => Valor::Texto(t(0).trim().to_string()),
        "contiene" => Valor::Si(t(0).contains(&t(1))),
        "empieza" => Valor::Si(t(0).starts_with(&t(1))),
        "reemplazar" => {
            let (base, de, por) = (t(0), t(1), t(2));
            if de.is_empty() || base.matches(&de).count().saturating_mul(por.len()) > TEXTO {
                Valor::Texto(base)
            } else {
                Valor::Texto(base.replace(&de, &por))
            }
        }
        "partir" => Valor::Lista(t(0).split(&t(1)).take(ELEMENTOS).map(|x| Valor::Texto(x.to_string())).collect()),
        "rellenar" => {
            let v = t(0);
            let falta = (n(1).clamp(0.0, 256.0) as usize).saturating_sub(v.chars().count());
            let con = a.get(2).map_or_else(|| String::from("0"), Valor::texto);
            let c = con.chars().next().unwrap_or('0');
            let mut s: String = core::iter::repeat_n(c, falta).collect();
            s.push_str(&v);
            Valor::Texto(s)
        }
        "bytes" => Valor::Texto(bytes(n(0))),
        "json" => json(&t(0)).unwrap_or_default(),
        _ => return None,
    })
}

/// El valor de una expresión; `None` si no se entiende.
pub fn evaluar(texto: &str, variables: &dyn Fn(&str) -> Option<Valor>) -> Option<Valor> {
    if texto.len() > LARGO {
        return None;
    }
    let mut a = Analisis { c: texto.chars().collect(), i: 0, variables, hondo: 0 };
    let v = a.condicion()?;
    a.blancos();
    (a.i == a.c.len()).then_some(v)
}

/// El texto con cada `{expresión}` puesta; la que no se entiende queda como
/// estaba escrita.
pub fn plantilla(texto: &str, variables: &dyn Fn(&str) -> Option<Valor>) -> String {
    let mut s = String::new();
    let mut resto = texto;
    while let Some(i) = resto.find(['{', '}']) {
        if s.len() > TEXTO {
            break;
        }
        s.push_str(&resto[..i]);
        let desde = &resto[i..];
        if desde.starts_with("{{") || desde.starts_with("}}") {
            s.push_str(&desde[..1]);
            resto = &desde[2..];
            continue;
        }
        // La llave que cierra, sin contar las de un texto entre comillas.
        let mut comilla = None;
        let fin = desde.char_indices().skip(1).find(|(_, c)| {
            match comilla {
                Some(q) if *c == q => comilla = None,
                Some(_) => {}
                None if matches!(*c, '"' | '\'') => comilla = Some(*c),
                None => return *c == '}',
            }
            false
        });
        match fin.filter(|_| desde.starts_with('{')) {
            Some((f, _)) => {
                match evaluar(&desde[1..f], variables) {
                    Some(v) => s.push_str(&v.texto()),
                    None => s.push_str(&desde[..=f]),
                }
                resto = &desde[f + 1..];
            }
            None => {
                s.push_str(&desde[..1]);
                resto = &desde[1..];
            }
        }
    }
    s.push_str(resto);
    s
}
