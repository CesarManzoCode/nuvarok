//! Los objetos de PDF y su lectura (PDF 32000-1 §7.2 y §7.3). El mismo lector
//! sirve para el archivo y para los flujos de contenido.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

/// Lo más anidado que se lee.
const HONDURA: u32 = 64;
/// Los elementos de un solo contenedor.
const ELEMENTOS: usize = 500_000;

#[derive(Clone, Debug, Default)]
pub enum Objeto {
    #[default]
    Nulo,
    Logico(bool),
    Entero(i64),
    Real(f64),
    Nombre(Rc<str>),
    Cadena(Rc<[u8]>),
    Lista(Rc<Vec<Objeto>>),
    Dicc(Rc<Dicc>),
    Flujo(Rc<Flujo>),
    Ref(u32, u16),
    /// Una palabra suelta: un operador del contenido, `obj`, `stream`…
    Palabra(Rc<str>),
}

#[derive(Clone, Debug, Default)]
pub struct Dicc(pub Vec<(Rc<str>, Objeto)>);

impl Dicc {
    pub fn obtener(&self, clave: &str) -> Option<&Objeto> {
        self.0.iter().find(|(k, _)| &**k == clave).map(|(_, v)| v)
    }
}

/// Un flujo: su diccionario y dónde están sus bytes en el archivo, sin descifrar ni
/// descomprimir.
#[derive(Clone, Debug)]
pub struct Flujo {
    pub dicc: Rc<Dicc>,
    pub desde: usize,
    pub hasta: usize,
    /// El objeto al que pertenece, que entra en su clave de cifrado.
    pub numero: u32,
    pub generacion: u16,
}

impl Objeto {
    pub fn numero(&self) -> Option<f64> {
        match self {
            Objeto::Entero(n) => Some(*n as f64),
            Objeto::Real(r) => Some(*r),
            _ => None,
        }
    }

    pub fn entero(&self) -> Option<i64> {
        match self {
            Objeto::Entero(n) => Some(*n),
            Objeto::Real(r) => Some(*r as i64),
            _ => None,
        }
    }

    pub fn nombre(&self) -> Option<&str> {
        match self {
            Objeto::Nombre(n) => Some(n),
            _ => None,
        }
    }

    pub fn cadena(&self) -> Option<&[u8]> {
        match self {
            Objeto::Cadena(c) => Some(c),
            _ => None,
        }
    }

    pub fn lista(&self) -> Option<&[Objeto]> {
        match self {
            Objeto::Lista(l) => Some(l),
            _ => None,
        }
    }

    /// El diccionario de un diccionario o de un flujo.
    pub fn dicc(&self) -> Option<&Dicc> {
        match self {
            Objeto::Dicc(d) => Some(d),
            Objeto::Flujo(f) => Some(&f.dicc),
            _ => None,
        }
    }
}

pub fn es_blanco(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

pub fn es_delimitador(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

#[derive(Clone)]
pub struct Lexico<'a> {
    pub d: &'a [u8],
    pub pos: usize,
}

/// Lo que puede salir además de un objeto.
pub enum Pieza {
    Objeto(Objeto),
    /// `]` o `>>`.
    Cierre,
}

impl<'a> Lexico<'a> {
    pub fn nuevo(d: &'a [u8], pos: usize) -> Lexico<'a> {
        Lexico { d, pos }
    }

    fn en(&self, i: usize) -> u8 {
        self.d.get(i).copied().unwrap_or(0)
    }

    pub fn saltar_blancos(&mut self) {
        while self.pos < self.d.len() {
            let b = self.d[self.pos];
            if es_blanco(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.pos < self.d.len() && !matches!(self.d[self.pos], 10 | 13) {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn regular(&mut self) -> &'a [u8] {
        let desde = self.pos.min(self.d.len());
        while self.pos < self.d.len() && !es_blanco(self.d[self.pos]) && !es_delimitador(self.d[self.pos]) {
            self.pos += 1;
        }
        &self.d[desde..self.pos.max(desde).min(self.d.len())]
    }

    fn nombre(&mut self) -> Objeto {
        let crudo = self.regular();
        let mut v = Vec::with_capacity(crudo.len());
        let mut i = 0;
        while i < crudo.len() {
            let hex = |b: u8| char::from(b).to_digit(16);
            if crudo[i] == b'#'
                && i + 2 < crudo.len()
                && let (Some(a), Some(b)) = (hex(crudo[i + 1]), hex(crudo[i + 2]))
            {
                v.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
            v.push(crudo[i]);
            i += 1;
        }
        Objeto::Nombre(String::from_utf8_lossy(&v).into())
    }

    fn literal(&mut self) -> Objeto {
        let mut v = Vec::new();
        let mut abiertos = 0u32;
        while self.pos < self.d.len() {
            let b = self.d[self.pos];
            self.pos += 1;
            match b {
                b'(' => {
                    abiertos += 1;
                    v.push(b);
                }
                b')' => {
                    if abiertos == 0 {
                        break;
                    }
                    abiertos -= 1;
                    v.push(b);
                }
                b'\\' => {
                    let c = self.en(self.pos);
                    self.pos += 1;
                    match c {
                        b'n' => v.push(10),
                        b'r' => v.push(13),
                        b't' => v.push(9),
                        b'b' => v.push(8),
                        b'f' => v.push(12),
                        b'0'..=b'7' => {
                            let mut n = u32::from(c - b'0');
                            for _ in 0..2 {
                                let d = self.en(self.pos);
                                if !(b'0'..=b'7').contains(&d) {
                                    break;
                                }
                                n = n * 8 + u32::from(d - b'0');
                                self.pos += 1;
                            }
                            v.push(n as u8);
                        }
                        // La barra al final de línea la continúa.
                        13 => {
                            if self.en(self.pos) == 10 {
                                self.pos += 1;
                            }
                        }
                        10 => {}
                        _ => v.push(c),
                    }
                }
                13 => {
                    if self.en(self.pos) == 10 {
                        self.pos += 1;
                    }
                    v.push(10);
                }
                _ => v.push(b),
            }
        }
        Objeto::Cadena(v.into())
    }

    fn hexadecimal(&mut self) -> Objeto {
        let mut v = Vec::new();
        let mut alto = None;
        while self.pos < self.d.len() {
            let b = self.d[self.pos];
            self.pos += 1;
            if b == b'>' {
                break;
            }
            let Some(n) = char::from(b).to_digit(16) else { continue };
            match alto.take() {
                None => alto = Some(n as u8),
                Some(a) => v.push(a << 4 | n as u8),
            }
        }
        if let Some(a) = alto {
            v.push(a << 4);
        }
        Objeto::Cadena(v.into())
    }

    /// La siguiente pieza; `None` al acabarse.
    pub fn pieza(&mut self, hondura: u32) -> Option<Pieza> {
        self.saltar_blancos();
        if self.pos >= self.d.len() {
            return None;
        }
        let b = self.d[self.pos];
        self.pos += 1;
        let o = match b {
            b'/' => self.nombre(),
            b'(' => self.literal(),
            b'<' if self.en(self.pos) == b'<' => {
                self.pos += 1;
                let partes = self.contenedor(hondura);
                let mut d = Vec::with_capacity(partes.len() / 2);
                let mut it = partes.into_iter();
                while let Some(k) = it.next() {
                    let Objeto::Nombre(k) = k else { continue };
                    let Some(v) = it.next() else { break };
                    d.push((k, v));
                }
                Objeto::Dicc(Rc::new(Dicc(d)))
            }
            b'<' => self.hexadecimal(),
            b'[' => Objeto::Lista(Rc::new(self.contenedor(hondura))),
            b']' => return Some(Pieza::Cierre),
            b'>' => {
                if self.en(self.pos) == b'>' {
                    self.pos += 1;
                }
                return Some(Pieza::Cierre);
            }
            b'{' => Objeto::Palabra("{".into()),
            b'}' => Objeto::Palabra("}".into()),
            b')' => return self.pieza(hondura),
            _ => {
                self.pos -= 1;
                let t = self.regular();
                clasificar(t)
            }
        };
        Some(Pieza::Objeto(o))
    }

    /// Los elementos hasta el cierre, con las referencias `n g R` ya juntas.
    fn contenedor(&mut self, hondura: u32) -> Vec<Objeto> {
        let mut v: Vec<Objeto> = Vec::new();
        if hondura >= HONDURA {
            self.pos = self.d.len();
            return v;
        }
        while let Some(p) = self.pieza(hondura + 1) {
            match p {
                Pieza::Cierre => break,
                Pieza::Objeto(Objeto::Palabra(p)) if &*p == "R" => juntar_referencia(&mut v),
                Pieza::Objeto(o) => {
                    if v.len() < ELEMENTOS {
                        v.push(o);
                    }
                }
            }
        }
        v
    }

    /// El siguiente objeto (o palabra); los cierres sueltos se saltan.
    pub fn objeto(&mut self) -> Option<Objeto> {
        loop {
            match self.pieza(0)? {
                Pieza::Objeto(o) => return Some(o),
                Pieza::Cierre => {}
            }
        }
    }
}

/// Cambia los dos enteros del final por una referencia.
pub fn juntar_referencia(v: &mut Vec<Objeto>) {
    let n = v.len();
    if n >= 2
        && let (Objeto::Entero(a), Objeto::Entero(b)) = (&v[n - 2], &v[n - 1])
        && let (Ok(a), Ok(b)) = (u32::try_from(*a), u16::try_from(*b))
    {
        v.truncate(n - 2);
        v.push(Objeto::Ref(a, b));
    }
}

fn clasificar(t: &[u8]) -> Objeto {
    let texto = core::str::from_utf8(t).unwrap_or("");
    match texto {
        "true" => return Objeto::Logico(true),
        "false" => return Objeto::Logico(false),
        "null" => return Objeto::Nulo,
        _ => {}
    }
    if t.first().is_some_and(|&b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.')) {
        if let Ok(n) = texto.parse::<i64>() {
            return Objeto::Entero(n);
        }
        if let Ok(n) = texto.parse::<f64>()
            && n.is_finite()
        {
            return Objeto::Real(n);
        }
        // Números mal escritos (`--3`, `1.2.3`): lo que se entienda.
        let limpio: String = texto.trim_start_matches(['+', '-']).chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if let Ok(n) = limpio.parse::<f64>() {
            return Objeto::Real(if texto.starts_with('-') { -n } else { n });
        }
    }
    Objeto::Palabra(String::from_utf8_lossy(t).into())
}
