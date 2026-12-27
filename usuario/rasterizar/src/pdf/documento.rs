//! La estructura del archivo (PDF 32000-1 §7.5 y §7.7): las tablas y los flujos de
//! referencias cruzadas, los flujos de objetos, los filtros y el árbol de páginas.
//! Si las tablas están mal, los objetos se buscan uno por uno en el archivo.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use super::cifrado::{Cifra, Cifrado};
use super::objetos::{Dicc, Flujo, Lexico, Objeto, es_blanco, juntar_referencia};
use crate::filtros;

/// Los objetos, secciones y páginas que se admiten.
const OBJETOS: u32 = 2_000_000;
const PAGINAS: usize = 20_000;

#[derive(Clone, Copy)]
enum Entrada {
    Libre,
    En(usize),
    Comprimido(u32, u32),
}

pub struct Documento {
    datos: Vec<u8>,
    /// Dónde está `%PDF` (hay archivos con basura delante).
    cabecera: usize,
    xref: BTreeMap<u32, Entrada>,
    trailer: Dicc,
    cifrado: Option<Cifrado>,
    /// El objeto del diccionario de cifrado, cuyas cadenas van en claro.
    sin_cifrar: Option<u32>,
    cache: RefCell<BTreeMap<u32, Objeto>>,
    leyendo: RefCell<BTreeSet<u32>>,
}

/// Una página con lo heredado ya resuelto.
#[derive(Clone)]
pub struct Pagina {
    pub dicc: Rc<Dicc>,
    pub recursos: Rc<Dicc>,
    /// `[x0 y0 x1 y1]` de la caja que se imprime, en puntos.
    pub caja: [f64; 4],
    pub giro: i64,
}

/// Los datos de un flujo y, si acaba en un filtro de imagen, cuál.
pub struct Datos {
    pub bytes: Vec<u8>,
    pub imagen: Option<(String, Rc<Dicc>)>,
}

fn buscar(d: &[u8], que: &[u8], desde: usize) -> Option<usize> {
    d.get(desde..)?.windows(que.len()).position(|w| w == que).map(|p| p + desde)
}

fn buscar_atras(d: &[u8], que: &[u8]) -> Option<usize> {
    d.windows(que.len()).rposition(|w| w == que)
}

impl Documento {
    pub fn abrir(datos: Vec<u8>) -> Result<Documento, String> {
        let cabecera = buscar(&datos[..datos.len().min(2048)], b"%PDF", 0)
            .ok_or_else(|| String::from("no es un PDF: falta su cabecera"))?;
        let mut doc = Documento {
            datos,
            cabecera,
            xref: BTreeMap::new(),
            trailer: Dicc::default(),
            cifrado: None,
            sin_cifrar: None,
            cache: RefCell::new(BTreeMap::new()),
            leyendo: RefCell::new(BTreeSet::new()),
        };
        let leidas = doc.leer_tablas();
        if leidas.is_err() || doc.trailer.obtener("Root").is_none() {
            doc.reconstruir()?;
        }
        doc.preparar_cifrado()?;
        if doc.catalogo().obtener("Pages").is_none() {
            doc.reconstruir()?;
            doc.preparar_cifrado()?;
        }
        if doc.catalogo().obtener("Pages").is_none() {
            return Err(String::from("el PDF está dañado: no se encuentra su árbol de páginas"));
        }
        Ok(doc)
    }

    fn preparar_cifrado(&mut self) -> Result<(), String> {
        self.cache.borrow_mut().clear();
        self.cifrado = None;
        let Some(e) = self.trailer.obtener("Encrypt").cloned() else { return Ok(()) };
        self.sin_cifrar = match e {
            Objeto::Ref(n, _) => Some(n),
            _ => None,
        };
        let d = self.resolver(&e);
        let Some(d) = d.dicc() else { return Ok(()) };
        // Las entradas del diccionario pueden ser indirectas.
        let d = Dicc(d.0.iter().map(|(k, v)| (k.clone(), self.resolver(v))).collect());
        let id = self.trailer.obtener("ID").map(|o| self.resolver(o));
        let id = id.as_ref().and_then(Objeto::lista).and_then(|l| l.first()).and_then(Objeto::cadena).unwrap_or(&[]);
        self.cifrado = Some(super::cifrado::preparar(&d, id)?);
        self.cache.borrow_mut().clear();
        Ok(())
    }

    fn leer_tablas(&mut self) -> Result<(), String> {
        let mal = || String::from("tabla de referencias dañada");
        let cola = self.datos.len().saturating_sub(4096);
        let p = buscar_atras(&self.datos[cola..], b"startxref").ok_or_else(mal)? + cola + 9;
        let mut siguiente = Lexico::nuevo(&self.datos, p).objeto().and_then(|o| o.entero()).and_then(|n| usize::try_from(n).ok());
        let mut vistas = BTreeSet::new();
        while let Some(pos) = siguiente.take() {
            if !vistas.insert(pos) || vistas.len() > 1000 {
                break;
            }
            let trailer = match self.seccion(pos) {
                Some(t) => t,
                None => self.seccion(pos.saturating_add(self.cabecera)).ok_or_else(mal)?,
            };
            // Un archivo híbrido trae además un flujo de referencias.
            if let Some(x) = trailer.obtener("XRefStm").and_then(Objeto::entero).and_then(|n| usize::try_from(n).ok()) {
                let _ = self.seccion(x);
            }
            siguiente = trailer.obtener("Prev").and_then(Objeto::entero).and_then(|n| usize::try_from(n).ok());
            for (k, v) in &trailer.0 {
                // La sección más nueva manda.
                if self.trailer.obtener(k).is_none() {
                    self.trailer.0.push((k.clone(), v.clone()));
                }
            }
        }
        Ok(())
    }

    fn anotar(&mut self, n: u32, e: Entrada) {
        if n < OBJETOS {
            self.xref.entry(n).or_insert(e);
        }
    }

    /// Una sección de referencias en `pos`: tabla o flujo. Devuelve su trailer.
    fn seccion(&mut self, pos: usize) -> Option<Dicc> {
        let datos = core::mem::take(&mut self.datos);
        let r = self.seccion_de(&datos, pos);
        self.datos = datos;
        match r? {
            Ok(trailer) => Some(trailer),
            Err(()) => {
                let (_, o) = self.indirecto(pos)?;
                let Objeto::Flujo(f) = o else { return None };
                self.flujo_de_referencias(&f)?;
                Some((*f.dicc).clone())
            }
        }
    }

    /// `Ok(Ok(trailer))` una tabla; `Ok(Err(()))` hay que leerlo como flujo.
    fn seccion_de(&mut self, d: &[u8], pos: usize) -> Option<Result<Dicc, ()>> {
        let mut l = Lexico::nuevo(d, pos);
        match l.objeto()? {
            Objeto::Palabra(p) if &*p == "xref" => {}
            Objeto::Entero(_) => return Some(Err(())),
            _ => return None,
        }
        loop {
            let primero = match l.objeto()? {
                Objeto::Entero(n) => n,
                Objeto::Palabra(p) if &*p == "trailer" => {
                    let t = l.objeto()?;
                    return Some(Ok(t.dicc()?.clone()));
                }
                _ => return None,
            };
            let cuantos = l.objeto()?.entero()?;
            let cuantos = u32::try_from(cuantos).ok().filter(|&c| c < OBJETOS)?;
            let primero = u32::try_from(primero).ok()?;
            for k in 0..cuantos {
                let en = l.objeto()?.entero()?;
                let _generacion = l.objeto()?.entero()?;
                let Objeto::Palabra(tipo) = l.objeto()? else { return None };
                let e = match (&*tipo, usize::try_from(en)) {
                    ("n", Ok(en)) if en > 0 => Entrada::En(en),
                    _ => Entrada::Libre,
                };
                self.anotar(primero.saturating_add(k), e);
            }
        }
    }

    /// §7.5.8: filas de campos en binario según `W`.
    fn flujo_de_referencias(&mut self, f: &Flujo) -> Option<()> {
        let d = self.decodificar(f, false).ok()?.bytes;
        let w: Vec<usize> = f.dicc.obtener("W")?.lista()?.iter().filter_map(Objeto::entero).map(|n| n.clamp(0, 8) as usize).collect();
        let [a, b, c] = w[..] else { return None };
        let ancho = a + b + c;
        if ancho == 0 {
            return None;
        }
        let total = f.dicc.obtener("Size").and_then(Objeto::entero).unwrap_or(0);
        let tramos: Vec<i64> = match f.dicc.obtener("Index").and_then(Objeto::lista) {
            Some(l) => l.iter().filter_map(Objeto::entero).collect(),
            None => alloc::vec![0, total],
        };
        let mut filas = d.chunks_exact(ancho);
        for par in tramos.chunks_exact(2) {
            let primero = u32::try_from(par[0]).ok()?;
            for k in 0..u32::try_from(par[1]).ok()?.min(OBJETOS) {
                let Some(fila) = filas.next() else { return Some(()) };
                let campo = |desde: usize, n: usize| fila[desde..desde + n].iter().fold(0u64, |v, &x| v << 8 | u64::from(x));
                let tipo = if a == 0 { 1 } else { campo(0, a) };
                let (x, y) = (campo(a, b), campo(a + b, c));
                let e = match tipo {
                    1 => Entrada::En(x as usize),
                    2 => Entrada::Comprimido(x as u32, y as u32),
                    _ => Entrada::Libre,
                };
                self.anotar(primero.saturating_add(k), e);
            }
        }
        Some(())
    }

    /// Las tablas no sirven: se recorre el archivo buscando `n g obj`.
    fn reconstruir(&mut self) -> Result<(), String> {
        let d = &self.datos;
        let mut xref = BTreeMap::new();
        let mut p = 0;
        while let Some(en) = buscar(d, b"obj", p) {
            p = en + 3;
            let atras = |mut i: usize, que: fn(u8) -> bool| {
                while i > 0 && que(d[i - 1]) {
                    i -= 1;
                }
                i
            };
            let a = atras(en, es_blanco);
            let b = atras(a, |b| b.is_ascii_digit());
            let c = atras(b, es_blanco);
            let e = atras(c, |b| b.is_ascii_digit());
            if a == en || b == a || c == b || e == c {
                continue;
            }
            if let Some(n) = core::str::from_utf8(&d[e..c]).ok().and_then(|s| s.parse::<u32>().ok())
                && n < OBJETOS
            {
                xref.insert(n, Entrada::En(e));
            }
        }
        let mut trailer = Dicc::default();
        let mut p = 0;
        while let Some(en) = buscar(d, b"trailer", p) {
            p = en + 7;
            if let Some(t) = Lexico::nuevo(d, p).objeto()
                && let Some(t) = t.dicc()
            {
                for (k, v) in &t.0 {
                    trailer.0.retain(|(x, _)| x != k);
                    trailer.0.push((k.clone(), v.clone()));
                }
            }
        }
        if xref.is_empty() {
            return Err(String::from("el PDF está dañado: no tiene objetos"));
        }
        self.xref = xref;
        self.cifrado = None;
        self.cache.borrow_mut().clear();
        // Lo que solo está en flujos de objetos, y la raíz si no hay trailer.
        let numeros: Vec<u32> = self.xref.keys().copied().collect();
        let mut comprimidos = Vec::new();
        for n in numeros {
            let o = self.objeto(n);
            let tipo = o.dicc().and_then(|d| d.obtener("Type")).and_then(Objeto::nombre).map(String::from);
            match tipo.as_deref() {
                Some("Catalog") if trailer.obtener("Root").is_none() => trailer.0.push(("Root".into(), Objeto::Ref(n, 0))),
                Some("XRef") => {
                    if let Some(d) = o.dicc() {
                        for k in ["Root", "Encrypt", "ID", "Info"] {
                            if let (None, Some(v)) = (trailer.obtener(k), d.obtener(k)) {
                                trailer.0.push((k.into(), v.clone()));
                            }
                        }
                    }
                }
                Some("ObjStm") => comprimidos.push(n),
                _ => {}
            }
        }
        self.trailer = trailer;
        // Con el archivo cifrado, los flujos de objetos se abren ya descifrados.
        if self.trailer.obtener("Encrypt").is_some() {
            self.preparar_cifrado()?;
        }
        for n in comprimidos {
            let Objeto::Flujo(f) = self.objeto(n) else { continue };
            for (k, numero) in self.indice_de_objetos(&f).into_iter().enumerate() {
                self.anotar(numero.0, Entrada::Comprimido(n, k as u32));
                if let Some((o, _)) = numero.1
                    && self.trailer.obtener("Root").is_none()
                    && o.dicc().and_then(|d| d.obtener("Type")).and_then(Objeto::nombre) == Some("Catalog")
                {
                    self.trailer.0.push(("Root".into(), Objeto::Ref(numero.0, 0)));
                }
            }
        }
        self.cache.borrow_mut().clear();
        Ok(())
    }

    /// El objeto `n g obj … endobj` en `pos`.
    fn indirecto(&self, pos: usize) -> Option<((u32, u16), Objeto)> {
        let mut l = Lexico::nuevo(&self.datos, pos);
        let n = u32::try_from(l.objeto()?.entero()?).ok()?;
        let g = u16::try_from(l.objeto()?.entero()?).unwrap_or(0);
        if !matches!(l.objeto()?, Objeto::Palabra(p) if &*p == "obj") {
            return None;
        }
        let mut v = Vec::new();
        while let Some(o) = l.objeto() {
            match o {
                Objeto::Palabra(p) if &*p == "R" => juntar_referencia(&mut v),
                Objeto::Palabra(p) if &*p == "endobj" => break,
                Objeto::Palabra(p) if &*p == "stream" => {
                    let Some(Objeto::Dicc(d)) = v.first() else { return None };
                    let mut desde = l.pos;
                    if self.datos.get(desde) == Some(&13) {
                        desde += 1;
                    }
                    if self.datos.get(desde) == Some(&10) {
                        desde += 1;
                    }
                    let largo = d.obtener("Length").map(|o| self.resolver(o)).and_then(|o| o.entero());
                    let hasta = largo
                        .and_then(|n| usize::try_from(n).ok())
                        .and_then(|n| desde.checked_add(n))
                        .filter(|&h| {
                            h <= self.datos.len() && {
                                let mut l = Lexico::nuevo(&self.datos, h);
                                l.saltar_blancos();
                                self.datos.get(l.pos..).is_some_and(|r| r.starts_with(b"endstream"))
                            }
                        })
                        .or_else(|| buscar(&self.datos, b"endstream", desde))
                        .unwrap_or(self.datos.len());
                    let f = Flujo { dicc: d.clone(), desde: desde.min(hasta), hasta, numero: n, generacion: g };
                    return Some(((n, g), Objeto::Flujo(Rc::new(f))));
                }
                Objeto::Palabra(_) => break,
                o => {
                    if v.len() < 8 {
                        v.push(o);
                    }
                }
            }
        }
        Some(((n, g), v.into_iter().next().unwrap_or(Objeto::Nulo)))
    }

    fn descifrar_cadenas(&self, o: Objeto, c: &Cifrado, n: u32, g: u16, hondura: u32) -> Objeto {
        if hondura > 32 {
            return o;
        }
        let dicc = |d: &Dicc| {
            Dicc(d.0.iter().map(|(k, v)| (k.clone(), self.descifrar_cadenas(v.clone(), c, n, g, hondura + 1))).collect())
        };
        match o {
            Objeto::Cadena(s) => Objeto::Cadena(c.descifrar(&s, c.cadenas, n, g).into()),
            Objeto::Lista(l) => Objeto::Lista(Rc::new(
                l.iter().map(|v| self.descifrar_cadenas(v.clone(), c, n, g, hondura + 1)).collect(),
            )),
            Objeto::Dicc(d) => Objeto::Dicc(Rc::new(dicc(&d))),
            Objeto::Flujo(f) => {
                Objeto::Flujo(Rc::new(Flujo { dicc: Rc::new(dicc(&f.dicc)), ..(*f).clone() }))
            }
            o => o,
        }
    }

    pub fn objeto(&self, n: u32) -> Objeto {
        if let Some(o) = self.cache.borrow().get(&n) {
            return o.clone();
        }
        // Un objeto que se pide a sí mismo (p. ej. su propio largo).
        if !self.leyendo.borrow_mut().insert(n) {
            return Objeto::Nulo;
        }
        let o = match self.xref.get(&n).copied() {
            Some(Entrada::En(pos)) => {
                let leido = self.indirecto(pos).filter(|(id, _)| id.0 == n).or_else(|| {
                    self.indirecto(pos.saturating_add(self.cabecera)).filter(|(id, _)| id.0 == n)
                });
                match (leido, &self.cifrado) {
                    (Some(((_, g), o)), Some(c)) if Some(n) != self.sin_cifrar && c.cadenas != Cifra::Ninguna => {
                        self.descifrar_cadenas(o, c, n, g, 0)
                    }
                    (Some((_, o)), _) => o,
                    (None, _) => Objeto::Nulo,
                }
            }
            Some(Entrada::Comprimido(flujo, k)) => self.comprimido(flujo, k),
            _ => Objeto::Nulo,
        };
        self.leyendo.borrow_mut().remove(&n);
        self.cache.borrow_mut().insert(n, o.clone());
        o
    }

    /// Los (número, (objeto, índice)) de un flujo de objetos.
    #[allow(clippy::type_complexity)]
    fn indice_de_objetos(&self, f: &Flujo) -> Vec<(u32, Option<(Objeto, usize)>)> {
        let Ok(d) = self.decodificar(f, true) else { return Vec::new() };
        let d = d.bytes;
        let n = f.dicc.obtener("N").and_then(Objeto::entero).unwrap_or(0).clamp(0, 100_000) as usize;
        let primero = f.dicc.obtener("First").and_then(Objeto::entero).unwrap_or(0).max(0) as usize;
        let mut l = Lexico::nuevo(&d, 0);
        let mut pares = Vec::new();
        for _ in 0..n {
            let (Some(numero), Some(desde)) = (l.objeto().and_then(|o| o.entero()), l.objeto().and_then(|o| o.entero())) else {
                break;
            };
            pares.push((numero.clamp(0, i64::from(OBJETOS)) as u32, desde.max(0) as usize));
        }
        pares
            .into_iter()
            .map(|(numero, desde)| {
                let en = primero.saturating_add(desde);
                let mut l = Lexico::nuevo(&d, en);
                (numero, l.objeto().map(|o| (o, en)))
            })
            .collect()
    }

    fn comprimido(&self, flujo: u32, k: u32) -> Objeto {
        let Objeto::Flujo(f) = self.objeto(flujo) else { return Objeto::Nulo };
        let mut salida = Objeto::Nulo;
        let mut cache = Vec::new();
        for (i, (numero, o)) in self.indice_de_objetos(&f).into_iter().enumerate() {
            let Some((o, _)) = o else { continue };
            if i as u32 == k {
                salida = o.clone();
            }
            if matches!(self.xref.get(&numero), Some(Entrada::Comprimido(x, j)) if *x == flujo && *j == i as u32) {
                cache.push((numero, o));
            }
        }
        // El flujo se abre una vez para todos sus objetos.
        self.cache.borrow_mut().extend(cache);
        salida
    }

    /// Sigue las referencias.
    pub fn resolver(&self, o: &Objeto) -> Objeto {
        let mut o = o.clone();
        for _ in 0..32 {
            match o {
                Objeto::Ref(n, _) => o = self.objeto(n),
                _ => return o,
            }
        }
        Objeto::Nulo
    }

    /// El valor de una clave, ya resuelto.
    pub fn de(&self, d: &Dicc, clave: &str) -> Objeto {
        d.obtener(clave).map_or(Objeto::Nulo, |o| self.resolver(o))
    }

    /// Los números de una lista, ya resueltos.
    pub fn numeros(&self, o: &Objeto) -> Vec<f64> {
        let o = self.resolver(o);
        o.lista().map_or_else(Vec::new, |l| l.iter().map(|v| self.resolver(v).numero().unwrap_or(0.0)).collect())
    }

    pub fn catalogo(&self) -> Rc<Dicc> {
        match self.trailer.obtener("Root").map(|r| self.resolver(r)) {
            Some(Objeto::Dicc(d)) => d,
            _ => Rc::default(),
        }
    }

    fn decodificar(&self, f: &Flujo, con_cifrado: bool) -> Result<Datos, String> {
        let crudo = self.datos.get(f.desde..f.hasta).unwrap_or(&[]);
        let tipo = f.dicc.obtener("Type").and_then(Objeto::nombre);
        let bytes = match &self.cifrado {
            Some(c) if con_cifrado && tipo != Some("XRef") && (c.metadatos || tipo != Some("Metadata")) => {
                c.descifrar(crudo, c.flujos, f.numero, f.generacion)
            }
            _ => crudo.to_vec(),
        };
        self.filtrar(&f.dicc, bytes)
    }

    /// Aplica los filtros de un diccionario de flujo (o de imagen en línea).
    pub fn filtrar(&self, dicc: &Dicc, mut bytes: Vec<u8>) -> Result<Datos, String> {
        let alguno = |a: &str, b: &str| dicc.obtener(a).or_else(|| dicc.obtener(b)).map_or(Objeto::Nulo, |o| self.resolver(o));
        let filtro = alguno("Filter", "F");
        let parametros = alguno("DecodeParms", "DP");
        let filtros: Vec<Objeto> = match &filtro {
            Objeto::Lista(l) => l.iter().take(16).map(|o| self.resolver(o)).collect(),
            Objeto::Nulo => Vec::new(),
            o => alloc::vec![o.clone()],
        };
        for (i, nombre) in filtros.iter().enumerate() {
            let p = match &parametros {
                Objeto::Lista(l) => l.get(i).map_or(Objeto::Nulo, |o| self.resolver(o)),
                o => o.clone(),
            };
            let p: Dicc = p.dicc().map(|d| Dicc(d.0.iter().map(|(k, v)| (k.clone(), self.resolver(v))).collect())).unwrap_or_default();
            let entero = |k: &str, def: i64| p.obtener(k).and_then(Objeto::entero).unwrap_or(def);
            let predecir = |v: Vec<u8>| {
                filtros::predictor(
                    v,
                    entero("Predictor", 1),
                    entero("Colors", 1).clamp(1, 64) as usize,
                    entero("BitsPerComponent", 8).clamp(1, 16) as usize,
                    entero("Columns", 1).clamp(1, 1 << 20) as usize,
                )
            };
            let tope = filtros::TOPE;
            bytes = match nombre.nombre().unwrap_or("") {
                "FlateDecode" | "Fl" => predecir(filtros::flate(&bytes, tope)?)?,
                "LZWDecode" | "LZW" => predecir(filtros::lzw(&bytes, entero("EarlyChange", 1) != 0, tope)?)?,
                "ASCII85Decode" | "A85" => filtros::ascii85(&bytes, tope)?,
                "ASCIIHexDecode" | "AHx" => filtros::hexadecimal(&bytes, tope)?,
                "RunLengthDecode" | "RL" => filtros::tramos(&bytes, tope)?,
                "Crypt" => bytes,
                otro => return Ok(Datos { bytes, imagen: Some((String::from(otro), Rc::new(p))) }),
            };
        }
        Ok(Datos { bytes, imagen: None })
    }

    pub fn datos(&self, f: &Flujo) -> Result<Datos, String> {
        self.decodificar(f, true)
    }

    /// Los bytes de un flujo que no es de imagen.
    pub fn contenido(&self, o: &Objeto) -> Result<Vec<u8>, String> {
        match self.resolver(o) {
            Objeto::Flujo(f) => {
                let d = self.datos(&f)?;
                match d.imagen {
                    Some((filtro, _)) => Err(alloc::format!("un flujo con el filtro {filtro}, sin soporte")),
                    None => Ok(d.bytes),
                }
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Las páginas en orden, con sus atributos heredados.
    pub fn paginas(&self) -> Vec<Pagina> {
        let mut salida = Vec::new();
        let mut vistos = BTreeSet::new();
        let raiz = self.catalogo().obtener("Pages").cloned().unwrap_or_default();
        // Carta, si ninguna página dice su tamaño.
        let base = Pagina { dicc: Rc::default(), recursos: Rc::default(), caja: [0.0, 0.0, 612.0, 792.0], giro: 0 };
        let mut pila = alloc::vec![(raiz, base, None::<[f64; 4]>)];
        while let Some((nodo, mut heredado, mut recorte)) = pila.pop() {
            if let Objeto::Ref(n, _) = nodo
                && !vistos.insert(n)
            {
                continue;
            }
            let Objeto::Dicc(d) = self.resolver(&nodo) else { continue };
            if let Objeto::Dicc(r) = self.de(&d, "Resources") {
                heredado.recursos = r;
            }
            let caja = |k: &str| {
                let v = self.numeros(&self.de(&d, k));
                match v[..] {
                    [a, b, c, e] if a != c && b != e => Some([a.min(c), b.min(e), a.max(c), b.max(e)]),
                    _ => None,
                }
            };
            if let Some(c) = caja("MediaBox") {
                heredado.caja = c;
            }
            recorte = caja("CropBox").or(recorte);
            if let Some(g) = self.de(&d, "Rotate").entero() {
                heredado.giro = g.rem_euclid(360);
            }
            match self.de(&d, "Kids").lista() {
                Some(hijos) => {
                    if pila.len() + hijos.len() <= PAGINAS * 2 {
                        pila.extend(hijos.iter().rev().map(|h| (h.clone(), heredado.clone(), recorte)));
                    }
                }
                None => {
                    if let Some(r) = recorte {
                        let c = heredado.caja;
                        let junta = [r[0].max(c[0]), r[1].max(c[1]), r[2].min(c[2]), r[3].min(c[3])];
                        if junta[2] > junta[0] && junta[3] > junta[1] {
                            heredado.caja = junta;
                        }
                    }
                    heredado.dicc = d.clone();
                    salida.push(heredado);
                    if salida.len() >= PAGINAS {
                        break;
                    }
                }
            }
        }
        salida
    }
}
