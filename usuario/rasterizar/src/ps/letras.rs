//! Las fuentes de PostScript (capítulo 5): las del sistema para las que el
//! documento no trae, las Type 1 incrustadas, las Type 42 (TrueType) y las Type 3,
//! y los operadores que muestran texto.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::objetos::{Clave, Dicc, Obj};
use super::{Fallo, Hecho, Interprete};
use crate::camino::{Camino, Matriz};
use crate::fuentes::tablas::ESTANDAR;
use crate::fuentes::truetype::TrueType;
use crate::fuentes::type1::Type1;
use crate::fuentes::{self, Estilo, nombre_de_unicode, unicode_de_nombre};
use crate::lienzo::Regla;

/// Las fuentes que se definen en un documento.
const FUENTES: usize = 1000;
/// Dónde guarda cada diccionario de fuente cuál es su programa.
const PROGRAMA: &str = "__programa__";

pub enum Programa {
    Sistema(Estilo),
    Type1(Type1),
    TrueType(TrueType, BTreeMap<Rc<str>, u16>),
    Tipo3,
}

pub struct Fuente {
    programa: Programa,
    /// La matriz con que se definió: lleva las unidades del programa al
    /// cuadratín.
    original: Matriz,
}

/// El nombre del carácter `c` en `StandardEncoding` o `ISOLatin1Encoding`
/// (PLRM, apéndice E).
pub fn de_codificacion(c: u32, latin: bool) -> &'static str {
    let i = c as usize;
    if !latin || c < 128 {
        if latin && c == 0x2D {
            return "minus";
        }
        return ESTANDAR.get(i).copied().unwrap_or(".notdef");
    }
    match c {
        0x90..=0x9F => [
            "dotlessi", "grave", "acute", "circumflex", "tilde", "macron", "breve", "dotaccent", "dieresis",
            ".notdef", "ring", "cedilla", ".notdef", "hungarumlaut", "ogonek", "caron",
        ][i - 0x90],
        0xA0 => "space",
        0xAD => "hyphen",
        0xA1..=0xFF => nombre_de_unicode(c).unwrap_or(".notdef"),
        _ => ".notdef",
    }
}

fn clave(n: &str) -> Clave {
    Clave::Nombre(n.into())
}

fn invalida() -> Fallo {
    Fallo::Error("invalidfont")
}

/// Lo que se le pide de más a `show`.
#[derive(Default)]
struct Extra {
    /// Añadido a cada carácter (`ashow`).
    cada: (f64, f64),
    /// Añadido al carácter de este código (`widthshow`).
    de: Option<(u8, f64, f64)>,
    /// Los avances que sustituyen a los propios (`xshow`…).
    avances: Option<(Vec<f64>, bool, bool)>,
}

/// Qué hacer con los contornos.
#[derive(Clone, Copy, PartialEq)]
enum Uso {
    Pintar,
    Camino,
    Medir,
}

impl Interprete<'_> {
    fn nueva_fuente(&mut self, programa: Programa, original: Matriz) -> Result<usize, Fallo> {
        if self.fuentes.len() >= FUENTES {
            return Err(Fallo::Error("limitcheck"));
        }
        self.fuentes.push(Rc::new(Fuente { programa, original }));
        Ok(self.fuentes.len() - 1)
    }

    fn copia_de(&mut self, d: &Dicc) -> Result<Dicc, Fallo> {
        let mapa = d.borrow().mapa.clone();
        let nuevo = self.dicc(mapa.len())?;
        nuevo.borrow_mut().mapa = mapa;
        Ok(nuevo)
    }

    fn matriz_de_letra(d: &Dicc) -> Matriz {
        let m = d.borrow().mapa.get(&clave("FontMatrix")).and_then(|o| Self::numeros_de(o).ok());
        match m.as_deref() {
            Some(&[a, b, c, e, f, g]) => Matriz::nueva(a, b, c, e, f, g),
            _ => Matriz::escala(0.001, 0.001),
        }
    }

    fn poner_matriz(&mut self, d: &Dicc, m: Matriz) -> Hecho {
        let v = [m.a, m.b, m.c, m.d, m.e, m.f].into_iter().map(Obj::Real).collect();
        let a = self.lista(v)?;
        d.borrow_mut().mapa.insert(clave("FontMatrix"), Obj::Lista(a, false));
        Ok(())
    }

    /// El diccionario de una fuente por su nombre; si no está, la del sistema.
    fn hallar(&mut self, nombre: &Obj) -> Result<Dicc, Fallo> {
        let k = nombre.clave().ok_or_else(invalida)?;
        if let Some(Obj::Dicc(d)) = self.fuentes_dicc.borrow().mapa.get(&k) {
            return Ok(d.clone());
        }
        let texto = match &k {
            Clave::Nombre(n) => n.to_string(),
            Clave::Entero(n) => n.to_string(),
        };
        if texto.contains("Symbol") || texto.contains("Dingbats") {
            self.avisar(alloc::format!("la fuente {texto} no viene incrustada: sus signos no salen"));
        }
        let id = self.nueva_fuente(Programa::Sistema(Estilo::de_nombre(&texto)), Matriz::escala(0.001, 0.001))?;
        let d = self.dicc(8)?;
        let codificacion = match self.sistema.borrow().mapa.get(&clave("StandardEncoding")) {
            Some(o) => o.clone(),
            None => Obj::Nulo,
        };
        {
            let mut m = d.borrow_mut();
            m.mapa.insert(clave("FontType"), Obj::Entero(1));
            m.mapa.insert(clave("FontName"), Obj::Nombre(texto.into(), false));
            m.mapa.insert(clave("Encoding"), codificacion);
            m.mapa.insert(clave("FID"), Obj::Fuente(id));
            m.mapa.insert(clave(PROGRAMA), Obj::Fuente(id));
        }
        self.poner_matriz(&d, Matriz::escala(0.001, 0.001))?;
        self.fuentes_dicc.borrow_mut().mapa.insert(k, Obj::Dicc(d.clone()));
        Ok(d)
    }

    fn definir(&mut self, nombre: Obj, d: Dicc) -> Hecho {
        let k = nombre.clave().ok_or_else(invalida)?;
        let propio = match d.borrow().mapa.get(&clave(PROGRAMA)) {
            Some(Obj::Fuente(k)) => Some(*k),
            _ => None,
        };
        let id = match propio {
            Some(id) => id,
            None => {
                let original = Self::matriz_de_letra(&d);
                let tipo = d.borrow().mapa.get(&clave("FontType")).and_then(Obj::numero).unwrap_or(1.0) as i64;
                let programa = match tipo {
                    3 => Programa::Tipo3,
                    42 => self.truetype_de(&d).unwrap_or_else(|| Programa::Sistema(Estilo::default())),
                    t => {
                        if t == 0 {
                            self.avisar("una fuente compuesta, que no se dibuja como debe");
                        }
                        let texto = match &k {
                            Clave::Nombre(n) => n.to_string(),
                            Clave::Entero(n) => n.to_string(),
                        };
                        Programa::Sistema(Estilo::de_nombre(&texto))
                    }
                };
                self.nueva_fuente(programa, original)?
            }
        };
        d.borrow_mut().mapa.insert(clave("FID"), Obj::Fuente(id));
        d.borrow_mut().mapa.insert(clave(PROGRAMA), Obj::Fuente(id));
        self.fuentes_dicc.borrow_mut().mapa.insert(k, Obj::Dicc(d));
        Ok(())
    }

    /// Una fuente Type 42: el TrueType va en las cadenas de `sfnts`.
    fn truetype_de(&mut self, d: &Dicc) -> Option<Programa> {
        let (sfnts, glifos) = {
            let d = d.borrow();
            (d.mapa.get(&clave("sfnts"))?.clone(), d.mapa.get(&clave("CharStrings"))?.clone())
        };
        let Obj::Lista(a, _) = sfnts else { return None };
        let mut datos = Vec::new();
        for trozo in a.copia() {
            let Obj::Cadena(c, _) = trozo else { return None };
            let mut v = c.copia();
            // Las cadenas de largo impar traen un byte de relleno.
            if v.len() % 2 == 1 {
                v.pop();
            }
            if datos.len() + v.len() > 64 << 20 {
                return None;
            }
            datos.extend_from_slice(&v);
        }
        let Obj::Dicc(g) = glifos else { return None };
        let nombres = g
            .borrow()
            .mapa
            .iter()
            .filter_map(|(k, v)| match k {
                Clave::Nombre(n) => Some((n.clone(), v.numero()? as u16)),
                Clave::Entero(_) => None,
            })
            .collect();
        Some(Programa::TrueType(TrueType::leer(datos)?, nombres))
    }

    /// `eexec`: la parte cifrada de una fuente Type 1. No se ejecuta: se lee la
    /// fuente entera y se salta.
    fn fuente_cifrada(&mut self) -> Hecho {
        let Obj::Archivo(f, _) = self.sacar()? else { return Err(invalida()) };
        let datos = f.contenido().map_err(Fallo::Grave)?;
        let pos = f.pos.get().min(datos.len());
        // Desde donde acabó la fuente anterior.
        let cerca = pos.saturating_sub(65536);
        let desde = datos[cerca..pos]
            .windows(11)
            .rposition(|w| w == b"cleartomark")
            .map_or(cerca, |p| cerca + p + 11);
        let fin = datos[pos..].windows(11).position(|w| w == b"cleartomark").map_or(datos.len(), |p| pos + p + 11);
        let letra = Type1::leer(&datos[desde..fin]);
        f.pos.set(fin);
        let d = match self.pila.pop() {
            Some(Obj::Dicc(d)) => d,
            otro => {
                if let Some(o) = otro {
                    self.meter(o)?;
                }
                let d = self.dicts.last().cloned().ok_or_else(invalida)?;
                if self.dicts.len() > 3 {
                    self.dicts.pop();
                }
                d
            }
        };
        let nombre = d.borrow().mapa.get(&clave("FontName")).cloned();
        let Some(nombre) = nombre else { return Err(invalida()) };
        match letra {
            Some(t) => {
                let original = Self::matriz_de_letra(&d);
                let id = self.nueva_fuente(Programa::Type1(t), original)?;
                d.borrow_mut().mapa.insert(clave(PROGRAMA), Obj::Fuente(id));
            }
            None => self.avisar("una fuente Type 1 incrustada no se pudo leer"),
        }
        self.definir(nombre, d)
    }

    fn letra_actual(&self) -> Result<(Dicc, Rc<Fuente>), Fallo> {
        let d = self.g.letra.clone().ok_or_else(invalida)?;
        let id = match d.borrow().mapa.get(&clave(PROGRAMA)) {
            Some(Obj::Fuente(k)) => *k,
            _ => return Err(invalida()),
        };
        let f = self.fuentes.get(id).cloned().ok_or_else(invalida)?;
        Ok((d, f))
    }

    fn nombre_de_codigo(d: &Dicc, c: u8) -> Rc<str> {
        match d.borrow().mapa.get(&clave("Encoding")) {
            Some(Obj::Lista(a, _)) => match a.en(usize::from(c)) {
                Some(Obj::Nombre(n, _)) => n,
                _ => ".notdef".into(),
            },
            _ => ESTANDAR[usize::from(c)].into(),
        }
    }

    /// Un glifo por su nombre: traza su contorno en `camino` (o lo pinta, si es de
    /// Type 3) y devuelve su avance en unidades del usuario.
    fn glifo(
        &mut self,
        d: &Dicc,
        f: &Fuente,
        codigo: Option<u8>,
        nombre: &str,
        (ux, uy): (f64, f64),
        camino: &mut Camino,
        uso: Uso,
    ) -> Result<(f64, f64), Fallo> {
        let propia = Self::matriz_de_letra(d);
        if matches!(f.programa, Programa::Tipo3) {
            return self.glifo_tipo3(d, codigo, nombre, propia, (ux, uy), uso);
        }
        // Del cuadratín del programa al espacio del usuario.
        let s = f.original.inversa().ok_or_else(invalida)?.luego(&propia);
        let m = s.luego(&Matriz::traslacion(ux, uy)).luego(&self.g.ctm);
        let mut trozo = Camino::default();
        let ancho = match &f.programa {
            Programa::Type1(t) => match t.de_nombre(nombre).or_else(|| t.de_nombre(".notdef")) {
                Some(g) => t.contorno(g, &m, &mut trozo),
                None => 0.0,
            },
            Programa::TrueType(t, nombres) => {
                let g = nombres
                    .get(nombre)
                    .copied()
                    .or_else(|| unicode_de_nombre(nombre).and_then(|u| t.de_unicode(u)))
                    .unwrap_or(0);
                let u = f64::from(t.unidades);
                t.contorno(g, &Matriz::escala(1.0 / u, 1.0 / u).luego(&m), &mut trozo);
                t.avance(g).map_or(0.5, |a| f64::from(a) / u)
            }
            Programa::Sistema(estilo) => {
                let ancho = estilo.avance(nombre) / 1000.0;
                if let Some(c) = unicode_de_nombre(nombre).and_then(char::from_u32) {
                    fuentes::del_sistema(c, ancho, *estilo, &m, &mut trozo);
                }
                ancho
            }
            Programa::Tipo3 => 0.0,
        };
        if uso != Uso::Medir {
            super::graficos::anexar(camino, &trozo, false);
        }
        Ok(s.aplicar_vector(ancho, 0.0))
    }

    fn glifo_tipo3(
        &mut self,
        d: &Dicc,
        codigo: Option<u8>,
        nombre: &str,
        propia: Matriz,
        (ux, uy): (f64, f64),
        uso: Uso,
    ) -> Result<(f64, f64), Fallo> {
        let (construir_glifo, construir_caracter) = {
            let d = d.borrow();
            (d.mapa.get(&clave("BuildGlyph")).cloned(), d.mapa.get(&clave("BuildChar")).cloned())
        };
        self.guardar_graficos();
        let marca = self.gpila.len();
        self.g.ctm = propia.luego(&Matriz::traslacion(ux, uy)).luego(&self.g.ctm);
        self.g.camino.limpiar();
        if uso != Uso::Pintar {
            // Solo se quiere el avance.
            let nada = Camino::default().poligonos(&Matriz::IDENTIDAD);
            self.g.recorte = self.destino.lienzo.cortar(&nada, Regla::Enrollado, &self.g.recorte);
        }
        self.ancho_glifo = (0.0, 0.0);
        let r = match (construir_glifo, construir_caracter) {
            (Some(p), _) => self
                .meter(Obj::Dicc(d.clone()))
                .and_then(|()| self.meter(Obj::Nombre(nombre.into(), false)))
                .and_then(|()| self.llamar(p)),
            (None, Some(p)) => {
                let codigo = codigo.unwrap_or(0);
                self.meter(Obj::Dicc(d.clone()))
                    .and_then(|()| self.meter(Obj::Entero(i64::from(codigo))))
                    .and_then(|()| self.llamar(p))
            }
            (None, None) => Err(invalida()),
        };
        self.restaurar_graficos(marca);
        r?;
        let (wx, wy) = self.ancho_glifo;
        Ok(propia.aplicar_vector(wx, wy))
    }

    fn mostrar(&mut self, texto: &[u8], extra: &Extra, uso: Uso) -> Result<(f64, f64), Fallo> {
        let (d, f) = self.letra_actual()?;
        let (mut x, mut y) = match uso {
            Uso::Medir => self.g.punto().unwrap_or((0.0, 0.0)),
            _ => self.g.punto()?,
        };
        let (x0, y0) = (x, y);
        let mut camino = Camino::default();
        for (i, &c) in texto.iter().take(100_000).enumerate() {
            let nombre = Self::nombre_de_codigo(&d, c);
            let (mut wx, mut wy) = self.glifo(&d, &f, Some(c), &nombre, (x, y), &mut camino, uso)?;
            if let Some((v, con_x, con_y)) = &extra.avances {
                let paso = usize::from(*con_x) + usize::from(*con_y);
                let en = |k: usize| v.get(i * paso + k).copied().unwrap_or(0.0);
                wx = if *con_x { en(0) } else { 0.0 };
                wy = if *con_y { en(usize::from(*con_x)) } else { 0.0 };
            }
            wx += extra.cada.0;
            wy += extra.cada.1;
            if let Some((cual, cx, cy)) = extra.de
                && cual == c
            {
                wx += cx;
                wy += cy;
            }
            x += wx;
            y += wy;
        }
        self.acabar_texto(camino, (x, y), uso);
        Ok((x - x0, y - y0))
    }

    fn acabar_texto(&mut self, camino: Camino, (x, y): (f64, f64), uso: Uso) {
        match uso {
            Uso::Pintar => {
                self.rellenar_camino(&camino, Regla::Enrollado);
            }
            Uso::Camino => super::graficos::anexar(&mut self.g.camino, &camino, false),
            Uso::Medir => return,
        }
        let (px, py) = self.g.ctm.aplicar(x, y);
        self.g.camino.mover(px, py);
    }

    fn cadena_mostrada(&mut self) -> Result<Vec<u8>, Fallo> {
        match self.sacar()? {
            Obj::Cadena(c, _) => Ok(c.copia()),
            _ => Err(Fallo::Error("typecheck")),
        }
    }

    fn avances(&mut self, con_x: bool, con_y: bool) -> Hecho {
        let o = self.sacar()?;
        // Una lista de números (las cadenas de números codificados no se leen).
        let v = Self::numeros_de(&o)?;
        let s = self.cadena_mostrada()?;
        self.mostrar(&s, &Extra { avances: Some((v, con_x, con_y)), ..Extra::default() }, Uso::Pintar).map(drop)
    }

    fn entre_caracteres(&mut self) -> Hecho {
        let s = self.cadena_mostrada()?;
        let proc = self.procedimiento()?;
        for (i, &c) in s.iter().take(100_000).enumerate() {
            if i > 0 {
                self.meter(Obj::Entero(i64::from(s[i - 1])))?;
                self.meter(Obj::Entero(i64::from(c)))?;
                self.llamar(proc.clone())?;
            }
            self.mostrar(&[c], &Extra::default(), Uso::Pintar)?;
        }
        Ok(())
    }

    fn por_caracter(&mut self) -> Hecho {
        let s = self.cadena_mostrada()?;
        let proc = self.procedimiento()?;
        for &c in s.iter().take(100_000) {
            let (wx, wy) = self.mostrar(&[c], &Extra::default(), Uso::Medir)?;
            self.meter(Obj::Entero(i64::from(c)))?;
            self.meter(Obj::Real(wx))?;
            self.meter(Obj::Real(wy))?;
            self.llamar(proc.clone())?;
        }
        Ok(())
    }

    fn escalar(&mut self, d: &Dicc, m: Matriz) -> Result<Dicc, Fallo> {
        let nuevo = self.copia_de(d)?;
        let actual = Self::matriz_de_letra(d);
        self.poner_matriz(&nuevo, actual.luego(&m))?;
        Ok(nuevo)
    }

    fn matriz_o_cuerpo(o: &Obj) -> Result<Matriz, Fallo> {
        if let Some(k) = o.numero() {
            return Ok(Matriz::escala(k, k));
        }
        match Self::numeros_de(o)?[..] {
            [a, b, c, d, e, f] => Ok(Matriz::nueva(a, b, c, d, e, f)),
            _ => Err(Fallo::Error("rangecheck")),
        }
    }

    pub(super) fn de_letras(&mut self, n: &'static str) -> Option<Hecho> {
        Some(match n {
            "findfont" => self.sacar().and_then(|k| {
                let d = self.hallar(&k)?;
                self.meter(Obj::Dicc(d))
            }),
            "scalefont" | "makefont" => self.sacar().and_then(|o| {
                let m = Self::matriz_o_cuerpo(&o)?;
                let d = self.un_dicc()?;
                let nuevo = self.escalar(&d, m)?;
                self.meter(Obj::Dicc(nuevo))
            }),
            "setfont" => self.un_dicc().map(|d| self.g.letra = Some(d)),
            "currentfont" | "rootfont" => match self.g.letra.clone() {
                Some(d) => self.meter(Obj::Dicc(d)),
                None => self.hallar(&Obj::nombre("Courier", false)).and_then(|d| self.meter(Obj::Dicc(d))),
            },
            "selectfont" => self.sacar().and_then(|o| {
                let m = Self::matriz_o_cuerpo(&o)?;
                let d = match self.sacar()? {
                    Obj::Dicc(d) => d,
                    k => self.hallar(&k)?,
                };
                self.g.letra = Some(self.escalar(&d, m)?);
                Ok(())
            }),
            "definefont" => self.un_dicc().and_then(|d| {
                let nombre = self.sacar()?;
                self.definir(nombre, d.clone())?;
                self.meter(Obj::Dicc(d))
            }),
            "undefinefont" => self.sacar().and_then(|k| {
                let k = k.clave().ok_or_else(invalida)?;
                self.fuentes_dicc.borrow_mut().mapa.remove(&k);
                Ok(())
            }),
            "composefont" => self.sacar().and_then(|_| {
                self.sacar()?;
                let nombre = self.sacar()?;
                self.avisar("una fuente compuesta, que no se dibuja como debe");
                let d = self.hallar(&nombre)?;
                self.meter(Obj::Dicc(d))
            }),
            "show" => self.cadena_mostrada().and_then(|s| self.mostrar(&s, &Extra::default(), Uso::Pintar).map(drop)),
            "ashow" => self.cadena_mostrada().and_then(|s| {
                let [ax, ay] = self.numeros()?;
                self.mostrar(&s, &Extra { cada: (ax, ay), ..Extra::default() }, Uso::Pintar).map(drop)
            }),
            "widthshow" => self.cadena_mostrada().and_then(|s| {
                let c = self.entero()? as u8;
                let [cx, cy] = self.numeros()?;
                self.mostrar(&s, &Extra { de: Some((c, cx, cy)), ..Extra::default() }, Uso::Pintar).map(drop)
            }),
            "awidthshow" => self.cadena_mostrada().and_then(|s| {
                let [ax, ay] = self.numeros()?;
                let c = self.entero()? as u8;
                let [cx, cy] = self.numeros()?;
                self.mostrar(&s, &Extra { cada: (ax, ay), de: Some((c, cx, cy)), avances: None }, Uso::Pintar).map(drop)
            }),
            "stringwidth" => self.cadena_mostrada().and_then(|s| {
                let (wx, wy) = self.mostrar(&s, &Extra::default(), Uso::Medir)?;
                self.meter(Obj::Real(wx))?;
                self.meter(Obj::Real(wy))
            }),
            "charpath" => self.sacar().and_then(|_| {
                let s = self.cadena_mostrada()?;
                self.mostrar(&s, &Extra::default(), Uso::Camino).map(drop)
            }),
            "xshow" => self.avances(true, false),
            "yshow" => self.avances(false, true),
            "xyshow" => self.avances(true, true),
            "kshow" => self.entre_caracteres(),
            "cshow" => self.por_caracter(),
            "glyphshow" => self.sacar().and_then(|o| {
                let Obj::Nombre(nombre, _) = o else { return Err(Fallo::Error("typecheck")) };
                let (d, f) = self.letra_actual()?;
                let (x, y) = self.g.punto()?;
                let mut camino = Camino::default();
                let (wx, wy) = self.glifo(&d, &f, None, &nombre, (x, y), &mut camino, Uso::Pintar)?;
                self.acabar_texto(camino, (x + wx, y + wy), Uso::Pintar);
                Ok(())
            }),
            "setcharwidth" => self.numeros::<2>().map(|[x, y]| self.ancho_glifo = (x, y)),
            "setcachedevice" => self.numeros::<6>().map(|v| self.ancho_glifo = (v[0], v[1])),
            "setcachedevice2" => self.numeros::<10>().map(|v| self.ancho_glifo = (v[0], v[1])),
            "eexec" => self.fuente_cifrada(),
            _ => return None,
        })
    }
}
