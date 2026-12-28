//! Los objetos de PostScript, sus archivos y el lector de su sintaxis (PostScript
//! Language Reference, 3.ª ed., capítulo 3).

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::pdf::objetos::{Lexico, Objeto, Pieza, es_blanco, es_delimitador};
use crate::{filtros, jpeg};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Clave {
    Nombre(Rc<str>),
    Entero(i64),
}

#[derive(Default)]
pub struct Diccionario {
    pub mapa: BTreeMap<Clave, Obj>,
    /// La capacidad declarada (`maxlength`).
    pub capacidad: usize,
}

pub type Dicc = Rc<RefCell<Diccionario>>;

#[derive(Clone)]
pub struct Cad {
    pub bytes: Rc<RefCell<Vec<u8>>>,
    pub desde: usize,
    pub largo: usize,
}

impl Cad {
    pub fn nueva(v: Vec<u8>) -> Cad {
        let largo = v.len();
        Cad { bytes: Rc::new(RefCell::new(v)), desde: 0, largo }
    }

    pub fn copia(&self) -> Vec<u8> {
        self.bytes.borrow().get(self.desde..self.desde + self.largo).unwrap_or(&[]).to_vec()
    }

    /// Escribe en la posición `i`; nada si no cabe.
    pub fn poner(&self, i: usize, v: &[u8]) -> bool {
        if i.checked_add(v.len()).is_none_or(|f| f > self.largo) {
            return false;
        }
        let desde = self.desde + i;
        match self.bytes.borrow_mut().get_mut(desde..desde + v.len()) {
            Some(d) => {
                d.copy_from_slice(v);
                true
            }
            None => false,
        }
    }

    pub fn tramo(&self, desde: usize, largo: usize) -> Option<Cad> {
        (desde.checked_add(largo)? <= self.largo)
            .then(|| Cad { bytes: self.bytes.clone(), desde: self.desde + desde, largo })
    }
}

#[derive(Clone)]
pub struct Arr {
    pub lista: Rc<RefCell<Vec<Obj>>>,
    pub desde: usize,
    pub largo: usize,
}

impl Arr {
    pub fn en(&self, i: usize) -> Option<Obj> {
        if i >= self.largo {
            return None;
        }
        self.lista.borrow().get(self.desde + i).cloned()
    }

    pub fn poner(&self, i: usize, o: Obj) -> bool {
        if i >= self.largo {
            return false;
        }
        match self.lista.borrow_mut().get_mut(self.desde + i) {
            Some(h) => {
                *h = o;
                true
            }
            None => false,
        }
    }

    pub fn copia(&self) -> Vec<Obj> {
        self.lista.borrow().get(self.desde..self.desde + self.largo).unwrap_or(&[]).to_vec()
    }

    pub fn tramo(&self, desde: usize, largo: usize) -> Option<Arr> {
        (desde.checked_add(largo)? <= self.largo)
            .then(|| Arr { lista: self.lista.clone(), desde: self.desde + desde, largo })
    }
}

#[derive(Clone)]
pub enum Obj {
    Nulo,
    Marca,
    Logico(bool),
    Entero(i64),
    Real(f64),
    /// El segundo campo: ejecutable.
    Nombre(Rc<str>, bool),
    Cadena(Cad, bool),
    Lista(Arr, bool),
    Dicc(Dicc),
    Operador(&'static str),
    Archivo(Rc<Fichero>, bool),
    /// El que da `save`: cuántos estados gráficos había.
    Guardado(usize),
    /// El identificador de una fuente definida.
    Fuente(usize),
}

impl Obj {
    pub fn nombre(t: &str, ejecutable: bool) -> Obj {
        Obj::Nombre(t.into(), ejecutable)
    }

    pub fn numero(&self) -> Option<f64> {
        match self {
            Obj::Entero(n) => Some(*n as f64),
            Obj::Real(r) => Some(*r),
            _ => None,
        }
    }

    pub fn ejecutable(&self) -> bool {
        match self {
            Obj::Nombre(_, x) | Obj::Cadena(_, x) | Obj::Lista(_, x) | Obj::Archivo(_, x) => *x,
            Obj::Operador(_) => true,
            _ => false,
        }
    }

    /// `cvx` y `cvlit`.
    pub fn con_ejecucion(self, x: bool) -> Obj {
        match self {
            Obj::Nombre(n, _) => Obj::Nombre(n, x),
            Obj::Cadena(c, _) => Obj::Cadena(c, x),
            Obj::Lista(a, _) => Obj::Lista(a, x),
            Obj::Archivo(f, _) => Obj::Archivo(f, x),
            o => o,
        }
    }

    pub fn clave(&self) -> Option<Clave> {
        Some(match self {
            Obj::Nombre(n, _) => Clave::Nombre(n.clone()),
            Obj::Cadena(c, _) => Clave::Nombre(String::from_utf8_lossy(&c.copia()).into()),
            Obj::Entero(n) => Clave::Entero(*n),
            Obj::Real(r) => Clave::Entero(*r as i64),
            Obj::Logico(b) => Clave::Nombre(if *b { "true".into() } else { "false".into() }),
            Obj::Operador(n) => Clave::Nombre((*n).into()),
            _ => return None,
        })
    }

    pub fn tipo(&self) -> &'static str {
        match self {
            Obj::Nulo => "nulltype",
            Obj::Marca => "marktype",
            Obj::Logico(_) => "booleantype",
            Obj::Entero(_) => "integertype",
            Obj::Real(_) => "realtype",
            Obj::Nombre(..) => "nametype",
            Obj::Cadena(..) => "stringtype",
            Obj::Lista(..) => "arraytype",
            Obj::Dicc(_) => "dicttype",
            Obj::Operador(_) => "operatortype",
            Obj::Archivo(..) => "filetype",
            Obj::Guardado(_) => "savetype",
            Obj::Fuente(_) => "fonttype",
        }
    }
}

/// Un archivo: el programa mismo o un filtro sobre otro. Los filtros se abren al
/// leerlos por primera vez, cuando el origen ya está donde empiezan sus datos.
pub struct Fichero {
    pub origen: Origen,
    pub pos: Cell<usize>,
}

pub enum Origen {
    Datos(Rc<Vec<u8>>),
    Filtro {
        de: Rc<Fichero>,
        filtro: Rc<str>,
        /// El fin de datos de `SubFileDecode` y cuántas veces pasa antes.
        fin: (Vec<u8>, usize),
        abierto: RefCell<Option<Rc<Vec<u8>>>>,
    },
}

impl Fichero {
    pub fn datos(d: Rc<Vec<u8>>) -> Rc<Fichero> {
        Rc::new(Fichero { origen: Origen::Datos(d), pos: Cell::new(0) })
    }

    pub fn filtro(de: Rc<Fichero>, filtro: &str, fin: (Vec<u8>, usize)) -> Rc<Fichero> {
        let origen = Origen::Filtro { de, filtro: filtro.into(), fin, abierto: RefCell::new(None) };
        Rc::new(Fichero { origen, pos: Cell::new(0) })
    }

    pub fn contenido(&self) -> Result<Rc<Vec<u8>>, String> {
        match &self.origen {
            Origen::Datos(d) => Ok(d.clone()),
            Origen::Filtro { de, filtro, fin, abierto } => {
                if let Some(d) = abierto.borrow().as_ref() {
                    return Ok(d.clone());
                }
                let d = Rc::new(abrir(de, filtro, fin)?);
                *abierto.borrow_mut() = Some(d.clone());
                Ok(d)
            }
        }
    }

    pub fn byte(&self) -> Result<Option<u8>, String> {
        let d = self.contenido()?;
        let p = self.pos.get();
        let b = d.get(p).copied();
        if b.is_some() {
            self.pos.set(p + 1);
        }
        Ok(b)
    }

    /// Hasta `n` bytes.
    pub fn leer(&self, n: usize) -> Result<Vec<u8>, String> {
        let d = self.contenido()?;
        let p = self.pos.get().min(d.len());
        let f = p.saturating_add(n).min(d.len());
        self.pos.set(f);
        Ok(d[p..f].to_vec())
    }
}

/// Descodifica desde donde está `de` hasta el fin de datos del filtro, y lo deja
/// después.
fn abrir(de: &Fichero, filtro: &str, fin: &(Vec<u8>, usize)) -> Result<Vec<u8>, String> {
    let d = de.contenido()?;
    let desde = de.pos.get().min(d.len());
    let resto = &d[desde..];
    let buscar = |que: &[u8]| resto.windows(que.len()).position(|w| w == que).map(|p| p + que.len());
    let (salida, usados) = match filtro {
        "ASCII85Decode" => {
            let fin = buscar(b"~>").unwrap_or(resto.len());
            (filtros::ascii85(&resto[..fin], filtros::TOPE)?, fin)
        }
        "ASCIIHexDecode" => {
            let fin = buscar(b">").unwrap_or(resto.len());
            (filtros::hexadecimal(&resto[..fin], filtros::TOPE)?, fin)
        }
        "FlateDecode" => {
            let mut salida = Vec::new();
            let cabecera = if resto.len() >= 2 && resto[0] & 0x0F == 8 { 2 } else { 0 };
            let usados = compresion::zlib::inflar(&resto[cabecera..], &mut salida, filtros::TOPE)
                .map_err(|e| String::from(e))?;
            (salida, (cabecera + usados + if cabecera > 0 { 4 } else { 0 }).min(resto.len()))
        }
        "DCTDecode" => {
            let fin = buscar(&[0xFF, 0xD9]).unwrap_or(resto.len());
            (jpeg::descodificar(&resto[..fin])?.datos, fin)
        }
        "LZWDecode" => (filtros::lzw(resto, true, filtros::TOPE)?, resto.len()),
        "RunLengthDecode" => (filtros::tramos(resto, filtros::TOPE)?, resto.len()),
        "ReusableStreamDecode" => (resto.to_vec(), resto.len()),
        "SubFileDecode" => {
            let (marca, veces) = fin;
            if marca.is_empty() {
                let n = (*veces).min(resto.len());
                let n = if *veces == 0 { resto.len() } else { n };
                (resto[..n].to_vec(), n)
            } else {
                let (mut p, mut vistas) = (0, 0);
                loop {
                    let Some(en) = resto[p..].windows(marca.len()).position(|w| w == marca.as_slice()) else {
                        break (resto.to_vec(), resto.len());
                    };
                    if vistas == *veces {
                        break (resto[..p + en].to_vec(), p + en + marca.len());
                    }
                    vistas += 1;
                    p += en + marca.len();
                }
            }
        }
        otro => return Err(alloc::format!("filtro de PostScript sin soporte: {otro}")),
    };
    de.pos.set(desde + usados);
    Ok(salida)
}

/// Lo que el lector encuentra.
pub enum Ficha {
    Objeto(Obj),
    /// `{`: empieza un procedimiento.
    Abre,
    Cierra,
}

fn numero(t: &str) -> Option<Obj> {
    let primero = t.bytes().next()?;
    if !(primero.is_ascii_digit() || matches!(primero, b'+' | b'-' | b'.')) {
        return None;
    }
    if let Ok(n) = t.parse::<i64>() {
        return Some(Obj::Entero(n));
    }
    // Con base: `16#FF`.
    if let Some((base, cifras)) = t.split_once('#') {
        let base = base.parse::<u32>().ok().filter(|b| (2..=36).contains(b))?;
        return i64::from_str_radix(cifras, base).ok().map(Obj::Entero);
    }
    if t.bytes().any(|b| b.is_ascii_digit()) && t.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)) {
        return t.parse::<f64>().ok().filter(|n| n.is_finite()).map(Obj::Real);
    }
    None
}

/// La siguiente ficha del archivo. Tras un nombre o un número se come un blanco,
/// para que los datos que sigan a un operador empiecen donde deben.
pub fn ficha(f: &Fichero) -> Result<Option<Ficha>, String> {
    let d = f.contenido()?;
    let d = d.as_slice();
    let mut i = f.pos.get().min(d.len());
    loop {
        match d.get(i) {
            Some(&b) if es_blanco(b) => i += 1,
            Some(b'%') => {
                while i < d.len() && !matches!(d[i], 10 | 13 | 12) {
                    i += 1;
                }
            }
            // Fin de trabajo (`^D`).
            Some(4) => i += 1,
            _ => break,
        }
    }
    if i >= d.len() {
        f.pos.set(i);
        return Ok(None);
    }
    let b = d[i];
    let siguiente = d.get(i + 1).copied().unwrap_or(0);
    let regular = |mut j: usize| {
        while j < d.len() && !es_blanco(d[j]) && !es_delimitador(d[j]) {
            j += 1;
        }
        j
    };
    let tragar = |mut j: usize| {
        if d.get(j) == Some(&13) && d.get(j + 1) == Some(&10) {
            j += 2;
        } else if d.get(j).is_some_and(|&b| es_blanco(b)) {
            j += 1;
        }
        j
    };
    let (ficha, fin) = match b {
        b'{' => (Ficha::Abre, i + 1),
        b'}' => (Ficha::Cierra, i + 1),
        b'[' | b']' => (Ficha::Objeto(Obj::nombre(if b == b'[' { "[" } else { "]" }, true)), i + 1),
        b'<' if siguiente == b'<' => (Ficha::Objeto(Obj::nombre("<<", true)), i + 2),
        b'>' if siguiente == b'>' => (Ficha::Objeto(Obj::nombre(">>", true)), i + 2),
        b'<' if siguiente == b'~' => {
            let desde = i + 2;
            let fin = d[desde..].windows(2).position(|w| w == b"~>").map_or(d.len(), |p| desde + p + 2);
            let v = filtros::ascii85(&d[desde..fin], filtros::TOPE)?;
            (Ficha::Objeto(Obj::Cadena(Cad::nueva(v), false)), fin)
        }
        b'(' | b'<' => {
            let mut l = Lexico::nuevo(d, i);
            match l.pieza(0) {
                Some(Pieza::Objeto(Objeto::Cadena(c))) => (Ficha::Objeto(Obj::Cadena(Cad::nueva(c.to_vec()), false)), l.pos),
                _ => (Ficha::Objeto(Obj::Nulo), l.pos),
            }
        }
        b'/' => {
            let inmediato = siguiente == b'/';
            let desde = i + 1 + usize::from(inmediato);
            let fin = regular(desde);
            let n: Rc<str> = String::from_utf8_lossy(&d[desde.min(fin)..fin]).into();
            // `//nombre` se resuelve al leerlo: se marca para el intérprete.
            let o = if inmediato {
                Obj::Nombre(alloc::format!("//{n}").into(), true)
            } else {
                Obj::Nombre(n, false)
            };
            (Ficha::Objeto(o), tragar(fin))
        }
        b')' | b'>' => (Ficha::Objeto(Obj::Nulo), i + 1),
        _ => {
            let fin = regular(i);
            let t = String::from_utf8_lossy(&d[i..fin]);
            let o = numero(&t).unwrap_or_else(|| Obj::Nombre(t.as_ref().into(), true));
            (Ficha::Objeto(o), tragar(fin))
        }
    };
    f.pos.set(fin);
    Ok(Some(ficha))
}
