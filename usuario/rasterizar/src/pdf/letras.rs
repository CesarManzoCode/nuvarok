//! Los diccionarios de fuente de PDF (§9): qué glifo es cada código, cuánto avanza
//! y de qué programa de fuente sale su contorno.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::documento::Documento;
use super::objetos::{Dicc, Lexico, Objeto};
use crate::camino::{Camino, Matriz};
use crate::fuentes::cff::Cff;
use crate::fuentes::tablas::{ESTANDAR, MAC_ROMAN, WIN_ANSI};
use crate::fuentes::truetype::TrueType;
use crate::fuentes::type1::Type1;
use crate::fuentes::{self, Estilo, nombre_de_unicode, unicode_de_nombre};

pub enum Programa {
    TrueType(TrueType),
    Cff(Cff),
    Type1(Type1),
    /// No viene incrustada o no se pudo leer: la tipografía del sistema.
    Sistema,
    /// Sus glifos son flujos de contenido.
    Tipo3 { procedimientos: Rc<Dicc>, matriz: Matriz, recursos: Rc<Dicc> },
}

/// Un rango de códigos de un CMap que da CID seguidos.
struct Rango {
    desde: u32,
    hasta: u32,
    cid: u32,
}

pub struct Letra {
    pub programa: Programa,
    compuesta: bool,
    pub vertical: bool,
    /// De dos bytes por código y CID igual al código.
    identidad: bool,
    espacios: Vec<(usize, u32, u32)>,
    rangos: Vec<Rango>,
    nombres: Vec<Option<Rc<str>>>,
    /// El PDF dio la codificación (no vale la del programa).
    codificada: bool,
    simbolica: bool,
    unicode: BTreeMap<u32, u32>,
    anchos: BTreeMap<u32, f64>,
    ancho_falta: Option<f64>,
    cid_a_gid: Vec<u16>,
    estilo: Estilo,
    pub aviso: Option<String>,
}

fn valor_hex(c: &[u8]) -> u32 {
    c.iter().take(4).fold(0, |v, &b| v << 8 | u32::from(b))
}

/// Los rangos de un CMap incrustado (§9.7.5) y de un `ToUnicode` (§9.10.3).
fn leer_cmap(datos: &[u8], mut tramo: impl FnMut(&str, &[Objeto])) {
    let mut l = Lexico::nuevo(datos, 0);
    let mut operandos: Vec<Objeto> = Vec::new();
    while let Some(o) = l.objeto() {
        match &o {
            Objeto::Palabra(p) => {
                if p.starts_with("begin") {
                    operandos.clear();
                } else if p.starts_with("end") {
                    tramo(p, &operandos);
                    operandos.clear();
                }
            }
            _ => {
                if operandos.len() < 1000 {
                    operandos.push(o);
                }
            }
        }
    }
}

impl Letra {
    pub fn leer(doc: &Documento, d: &Dicc) -> Letra {
        let subtipo = doc.de(d, "Subtype");
        let subtipo = subtipo.nombre().unwrap_or("");
        let mut letra = Letra {
            programa: Programa::Sistema,
            compuesta: subtipo == "Type0",
            vertical: false,
            identidad: false,
            espacios: Vec::new(),
            rangos: Vec::new(),
            nombres: Vec::new(),
            codificada: false,
            simbolica: false,
            unicode: BTreeMap::new(),
            anchos: BTreeMap::new(),
            ancho_falta: None,
            cid_a_gid: Vec::new(),
            estilo: Estilo::default(),
            aviso: None,
        };
        letra.leer_unicode(doc, d);
        if letra.compuesta {
            letra.leer_compuesta(doc, d);
        } else {
            letra.leer_simple(doc, d, subtipo);
        }
        letra
    }

    fn leer_unicode(&mut self, doc: &Documento, d: &Dicc) {
        let Objeto::Flujo(f) = doc.de(d, "ToUnicode") else { return };
        let Ok(datos) = doc.datos(&f) else { return };
        // El destino va en UTF-16BE; se toma el primer carácter.
        let destino = |c: &[u8]| -> u32 {
            let primero = valor_hex(c.get(..2).unwrap_or(c));
            match c.get(2..4) {
                Some(b) if (0xD800..0xDC00).contains(&primero) => {
                    0x10000 + ((primero - 0xD800) << 10) + (valor_hex(b).wrapping_sub(0xDC00) & 0x3FF)
                }
                _ => primero,
            }
        };
        let unicode = &mut self.unicode;
        leer_cmap(&datos.bytes, |fin, v| match fin {
            "endbfchar" => {
                for par in v.chunks_exact(2) {
                    if let (Some(a), Some(b)) = (par[0].cadena(), par[1].cadena())
                        && unicode.len() < 70_000
                    {
                        unicode.insert(valor_hex(a), destino(b));
                    }
                }
            }
            "endbfrange" => {
                for t in v.chunks_exact(3) {
                    let (Some(a), Some(z)) = (t[0].cadena(), t[1].cadena()) else { continue };
                    let (a, z) = (valor_hex(a), valor_hex(z));
                    for (k, c) in (a..=z.min(a.saturating_add(65535))).enumerate() {
                        let u = match &t[2] {
                            Objeto::Cadena(s) => destino(s).wrapping_add(k as u32),
                            Objeto::Lista(l) => match l.get(k).and_then(Objeto::cadena) {
                                Some(s) => destino(s),
                                None => break,
                            },
                            _ => break,
                        };
                        if unicode.len() >= 70_000 {
                            break;
                        }
                        unicode.insert(c, u);
                    }
                }
            }
            _ => {}
        });
    }

    /// El programa incrustado que señala el descriptor.
    fn leer_programa(&mut self, doc: &Documento, descriptor: &Dicc) {
        let flujo = |k: &str| match doc.de(descriptor, k) {
            Objeto::Flujo(f) => doc.datos(&f).ok().map(|d| (f, d.bytes)),
            _ => None,
        };
        if let Some((_, datos)) = flujo("FontFile2") {
            self.programa = match TrueType::leer(datos) {
                Some(t) => Programa::TrueType(t),
                None => Programa::Sistema,
            };
        } else if let Some((f, datos)) = flujo("FontFile3") {
            let tipo = doc.de(&f.dicc, "Subtype");
            let como_truetype = tipo.nombre() == Some("OpenType") && datos.windows(4).take(600).any(|w| w == b"glyf");
            self.programa = if como_truetype {
                TrueType::leer(datos).map_or(Programa::Sistema, Programa::TrueType)
            } else {
                Cff::leer(datos).map_or(Programa::Sistema, Programa::Cff)
            };
        } else if let Some((_, datos)) = flujo("FontFile") {
            self.programa = match Type1::leer(&datos) {
                Some(t) => Programa::Type1(t),
                // Algunos ponen aquí un CFF.
                None => Cff::leer(datos).map_or(Programa::Sistema, Programa::Cff),
            };
        } else {
            return;
        }
        if matches!(self.programa, Programa::Sistema) {
            self.aviso = Some(String::from("una fuente incrustada no se pudo leer; va con la del sistema"));
        }
    }

    fn leer_descriptor(&mut self, doc: &Documento, d: &Dicc) -> Rc<Dicc> {
        let descriptor = match doc.de(d, "FontDescriptor") {
            Objeto::Dicc(d) => d,
            _ => Rc::default(),
        };
        let banderas = doc.de(&descriptor, "Flags").entero().unwrap_or(0);
        let base = doc.de(d, "BaseFont");
        self.estilo = Estilo::de_nombre(base.nombre().unwrap_or(""));
        self.estilo.fija |= banderas & 1 != 0;
        self.estilo.serifa |= banderas & 2 != 0;
        self.estilo.cursiva |= banderas & 64 != 0;
        self.estilo.negrita |= doc.de(&descriptor, "StemV").numero().is_some_and(|v| v >= 120.0);
        self.simbolica = banderas & 4 != 0;
        descriptor
    }

    fn leer_simple(&mut self, doc: &Documento, d: &Dicc, subtipo: &str) {
        let descriptor = self.leer_descriptor(doc, d);
        let base = doc.de(d, "BaseFont");
        let base = base.nombre().unwrap_or("").to_string();
        if subtipo == "Type3" {
            let matriz = match doc.numeros(&doc.de(d, "FontMatrix"))[..] {
                [a, b, c, e, f, g] => Matriz::nueva(a, b, c, e, f, g),
                _ => Matriz::escala(0.001, 0.001),
            };
            let de = |k: &str| match doc.de(d, k) {
                Objeto::Dicc(d) => d,
                _ => Rc::default(),
            };
            self.programa = Programa::Tipo3 { procedimientos: de("CharProcs"), matriz, recursos: de("Resources") };
        } else {
            self.leer_programa(doc, &descriptor);
        }
        if base.ends_with("Symbol") || base.ends_with("ZapfDingbats") {
            self.simbolica = true;
            if matches!(self.programa, Programa::Sistema) && self.unicode.is_empty() {
                self.aviso = Some(alloc::format!("la fuente {base} no viene incrustada: sus signos no salen"));
            }
        }
        // La codificación: la base y las diferencias.
        let codificacion = doc.de(d, "Encoding");
        let (nombre_base, diferencias) = match &codificacion {
            Objeto::Nombre(n) => (Some(n.clone()), Objeto::Nulo),
            Objeto::Dicc(e) => (doc.de(e, "BaseEncoding").nombre().map(Rc::from), doc.de(e, "Differences")),
            _ => (None, Objeto::Nulo),
        };
        self.codificada = !matches!(codificacion, Objeto::Nulo);
        let alta = |t: &[u16; 128], c: usize| -> Option<Rc<str>> {
            let u = if c >= 128 { u32::from(t[c - 128]) } else { c as u32 };
            if c < 32 || u == 0 {
                return None;
            }
            // La comilla y el acento grave de ASCII son los rectos.
            nombre_de_unicode(u).map(Rc::from)
        };
        let mut nombres: Vec<Option<Rc<str>>> = (0..256)
            .map(|c| match nombre_base.as_deref() {
                Some("WinAnsiEncoding") => alta(&WIN_ANSI, c),
                Some("MacRomanEncoding") => alta(&MAC_ROMAN, c),
                _ => Some(ESTANDAR[c]).filter(|n| *n != ".notdef").map(Rc::from),
            })
            .collect();
        // Sin base declarada, un programa incrustado manda con la suya.
        let propia = nombre_base.is_none() && !matches!(self.programa, Programa::Sistema | Programa::Tipo3 { .. });
        if propia {
            nombres = alloc::vec![None; 256];
        }
        if matches!(self.programa, Programa::Tipo3 { .. }) {
            nombres = alloc::vec![None; 256];
        }
        if let Some(l) = diferencias.lista() {
            let mut c = 0usize;
            for o in l {
                match doc.resolver(o) {
                    Objeto::Entero(n) => c = n.clamp(0, 256) as usize,
                    Objeto::Nombre(n) => {
                        if let Some(h) = nombres.get_mut(c) {
                            *h = Some(n);
                        }
                        c += 1;
                    }
                    _ => {}
                }
            }
        }
        self.nombres = nombres;
        // Los anchos van en milésimas (en Type 3, en las unidades del glifo).
        let primero = doc.de(d, "FirstChar").entero().unwrap_or(0).clamp(0, 255) as u32;
        let escala = match &self.programa {
            Programa::Tipo3 { matriz, .. } => matriz.a,
            _ => 0.001,
        };
        if let Some(l) = doc.de(d, "Widths").lista() {
            for (k, w) in l.iter().take(256).enumerate() {
                if let Some(w) = doc.resolver(w).numero() {
                    self.anchos.insert(primero + k as u32, w * escala);
                }
            }
            self.ancho_falta = Some(doc.de(&descriptor, "MissingWidth").numero().unwrap_or(0.0) * escala);
        }
    }

    fn leer_compuesta(&mut self, doc: &Documento, d: &Dicc) {
        match doc.de(d, "Encoding") {
            Objeto::Nombre(n) if &*n == "Identity-H" || &*n == "Identity-V" => {
                self.identidad = true;
                self.vertical = n.ends_with('V');
            }
            Objeto::Flujo(f) => {
                if let Ok(datos) = doc.datos(&f) {
                    let (espacios, rangos) = (&mut self.espacios, &mut self.rangos);
                    leer_cmap(&datos.bytes, |fin, v| match fin {
                        "endcodespacerange" => {
                            for par in v.chunks_exact(2) {
                                if let (Some(a), Some(z)) = (par[0].cadena(), par[1].cadena())
                                    && espacios.len() < 100
                                {
                                    espacios.push((a.len().clamp(1, 4), valor_hex(a), valor_hex(z)));
                                }
                            }
                        }
                        "endcidrange" => {
                            for t in v.chunks_exact(3) {
                                if let (Some(a), Some(z), Some(cid)) = (t[0].cadena(), t[1].cadena(), t[2].entero())
                                    && rangos.len() < 20_000
                                {
                                    rangos.push(Rango { desde: valor_hex(a), hasta: valor_hex(z), cid: cid.max(0) as u32 });
                                }
                            }
                        }
                        "endcidchar" => {
                            for par in v.chunks_exact(2) {
                                if let (Some(a), Some(cid)) = (par[0].cadena(), par[1].entero())
                                    && rangos.len() < 20_000
                                {
                                    let a = valor_hex(a);
                                    rangos.push(Rango { desde: a, hasta: a, cid: cid.max(0) as u32 });
                                }
                            }
                        }
                        _ => {}
                    });
                    self.vertical = doc.de(&f.dicc, "WMode").entero() == Some(1);
                }
            }
            Objeto::Nombre(n) => {
                self.identidad = true;
                self.aviso = Some(alloc::format!("el mapa de caracteres {n} no está: ese texto puede salir mal"));
            }
            _ => self.identidad = true,
        }
        let hijas = doc.de(d, "DescendantFonts");
        let Some(Objeto::Dicc(h)) = hijas.lista().and_then(|l| l.first()).map(|o| doc.resolver(o)) else { return };
        let descriptor = self.leer_descriptor(doc, &h);
        self.leer_programa(doc, &descriptor);
        self.ancho_falta = Some(doc.de(&h, "DW").numero().unwrap_or(1000.0) / 1000.0);
        if let Some(l) = doc.de(&h, "W").lista() {
            let mut i = 0;
            // `c [w…]` o `primero último w`.
            while i + 1 < l.len() && self.anchos.len() < 70_000 {
                let c = doc.resolver(&l[i]).entero().unwrap_or(0).max(0) as u32;
                match doc.resolver(&l[i + 1]) {
                    Objeto::Lista(w) => {
                        for (k, w) in w.iter().take(65536).enumerate() {
                            if let Some(w) = doc.resolver(w).numero() {
                                self.anchos.insert(c.saturating_add(k as u32), w / 1000.0);
                            }
                        }
                        i += 2;
                    }
                    u => {
                        let u = u.entero().unwrap_or(0).max(0) as u32;
                        let w = l.get(i + 2).map(|o| doc.resolver(o)).and_then(|o| o.numero()).unwrap_or(0.0);
                        for k in c..=u.min(c.saturating_add(65535)) {
                            self.anchos.insert(k, w / 1000.0);
                        }
                        i += 3;
                    }
                }
            }
        }
        if let Objeto::Flujo(f) = doc.de(&h, "CIDToGIDMap")
            && let Ok(datos) = doc.datos(&f)
        {
            self.cid_a_gid = datos.bytes.chunks_exact(2).take(65536).map(|b| u16::from_be_bytes([b[0], b[1]])).collect();
        }
    }

    /// El siguiente código de la cadena: (código, CID, bytes que ocupa).
    pub fn siguiente(&self, s: &[u8]) -> (u32, u32, usize) {
        if !self.compuesta {
            let c = u32::from(s.first().copied().unwrap_or(0));
            return (c, c, 1);
        }
        let mut largo = 2.min(s.len()).max(1);
        if !self.identidad {
            let cabe = |n: usize| {
                let v = valor_hex(s.get(..n).unwrap_or(s));
                self.espacios.iter().any(|&(l, a, z)| l == n && v >= a && v <= z)
            };
            if let Some(n) = (1..=4.min(s.len())).find(|&n| cabe(n)) {
                largo = n;
            }
        }
        let codigo = valor_hex(s.get(..largo).unwrap_or(s));
        let cid = if self.identidad {
            codigo
        } else {
            self.rangos
                .iter()
                .find(|r| codigo >= r.desde && codigo <= r.hasta)
                .map_or(0, |r| r.cid.saturating_add(codigo - r.desde))
        };
        (codigo, cid, largo)
    }

    fn caracter(&self, codigo: u32) -> Option<u32> {
        if let Some(&u) = self.unicode.get(&codigo) {
            return Some(u);
        }
        if self.compuesta {
            return None;
        }
        self.nombres.get(codigo as usize).and_then(|n| n.as_deref()).and_then(unicode_de_nombre)
    }

    pub fn nombre(&self, codigo: u32) -> Option<&str> {
        self.nombres.get(codigo as usize).and_then(|n| n.as_deref())
    }

    /// El ancho que declara el PDF, en unidades de texto.
    pub fn ancho_declarado(&self, codigo: u32, cid: u32) -> Option<f64> {
        let k = if self.compuesta { cid } else { codigo };
        self.anchos.get(&k).copied().or(self.ancho_falta)
    }

    fn glifo_truetype(&self, t: &TrueType, codigo: u32, cid: u32) -> Option<u16> {
        if self.compuesta {
            return Some(match self.cid_a_gid.is_empty() {
                true => cid.min(65535) as u16,
                false => self.cid_a_gid.get(cid as usize).copied().unwrap_or(0),
            });
        }
        let c = codigo as u8;
        let por_nombre = || {
            let nombre = self.nombre(codigo)?;
            unicode_de_nombre(nombre).and_then(|u| t.de_unicode(u)).or_else(|| {
                let mac = MAC_ROMAN.iter().position(|&u| unicode_de_nombre(nombre) == Some(u32::from(u)));
                mac.and_then(|k| t.de_codigo((k + 128) as u8))
            })
        };
        if self.simbolica && !self.codificada { t.de_codigo(c).or_else(por_nombre) } else { por_nombre().or_else(|| t.de_codigo(c)) }
    }

    /// Traza el glifo (cuadratín = 1, llevado por `m`) y devuelve su avance.
    pub fn trazar(&self, codigo: u32, cid: u32, m: &Matriz, camino: &mut Camino) -> f64 {
        let declarado = self.ancho_declarado(codigo, cid);
        match &self.programa {
            Programa::TrueType(t) => {
                if let Some(g) = self.glifo_truetype(t, codigo, cid) {
                    let u = f64::from(t.unidades);
                    t.contorno(g, &Matriz::escala(1.0 / u, 1.0 / u).luego(m), camino);
                    return declarado.unwrap_or_else(|| t.avance(g).map_or(0.5, |a| f64::from(a) / u));
                }
            }
            Programa::Cff(f) => {
                let g = if self.compuesta {
                    if f.cid { f.de_cid(cid.min(65535) as u16) } else { cid.min(65535) as u16 }
                } else {
                    self.nombre(codigo)
                        .and_then(|n| {
                            f.de_nombre(n).or_else(|| {
                                // El mismo carácter con otro nombre.
                                let u = unicode_de_nombre(n)?;
                                f.de_nombre(nombre_de_unicode(u)?)
                            })
                        })
                        .unwrap_or_else(|| f.de_codigo(codigo as u8))
                };
                let a = f.contorno(g, m, camino);
                return declarado.unwrap_or(a);
            }
            Programa::Type1(t) => {
                let nombre = self
                    .nombre(codigo)
                    .map(String::from)
                    .or_else(|| t.codificacion.get(codigo as usize).cloned())
                    .unwrap_or_default();
                let g = t.de_nombre(&nombre).or_else(|| t.de_nombre(".notdef"));
                if let Some(g) = g {
                    let a = t.contorno(g, m, camino);
                    return declarado.unwrap_or(a);
                }
            }
            Programa::Sistema => {}
            Programa::Tipo3 { .. } => return declarado.unwrap_or(0.0),
        }
        let c = self.caracter(codigo);
        let ancho = declarado.unwrap_or_else(|| {
            let nombre = self.nombre(codigo).or_else(|| c.and_then(nombre_de_unicode)).unwrap_or("");
            self.estilo.avance(nombre) / 1000.0
        });
        if let Some(c) = c.and_then(char::from_u32) {
            fuentes::del_sistema(c, ancho, self.estilo, m, camino);
        }
        ancho
    }
}
