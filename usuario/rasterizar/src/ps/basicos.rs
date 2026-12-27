//! La pila, la aritmética, las listas, las cadenas, los diccionarios, el control y
//! los archivos (PostScript Language Reference, capítulo 8).

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::objetos::{Arr, Cad, Clave, Dicc, Ficha, Fichero, Obj, ficha};
use super::{Fallo, Hecho, Interprete, Marco};
use crate::numeros::{absoluto, arcotangente2, coseno, exponencial, logaritmo, piso, potencia, raiz, seno, techo, truncar};

/// Los operadores que hay.
const OPERADORES: &[&str] = &[
    "pop", "exch", "dup", "copy", "index", "roll", "clear", "count", "mark", "cleartomark", "counttomark",
    "add", "sub", "mul", "div", "idiv", "mod", "neg", "abs", "ceiling", "floor", "round", "truncate", "sqrt", "exp",
    "ln", "log", "sin", "cos", "atan", "rand", "srand", "rrand", "eq", "ne", "gt", "ge", "lt", "le", "and", "or",
    "xor", "not", "bitshift", "max", "min", "type", "cvx", "cvlit", "xcheck", "executeonly", "noaccess", "readonly",
    "rcheck", "wcheck", "cvi", "cvr", "cvn", "cvs", "cvrs", "array", "string", "length", "get", "put",
    "getinterval", "putinterval", "forall", "astore", "aload", "search", "anchorsearch", "token", "[", "]",
    "packedarray", "dict", "<<", ">>", "begin", "end", "def", "load", "store", "known", "where", "currentdict",
    "countdictstack", "dictstack", "cleardictstack", "maxlength", "undef", "exec", "if", "ifelse", "for", "repeat",
    "loop", "exit", "stopped", "stop", "countexecstack", "execstack", "quit", "start", "save", "restore",
    "vmstatus", "vmreclaim", "setglobal", "currentglobal", "gcheck", "usertime", "realtime", "findresource",
    "defineresource", "resourcestatus", "resourceforall", "undefineresource", "findencoding", "bind", "print", "=",
    "==", "stack", "pstack", "flush", "currentfile", "closefile", "readstring", "readhexstring", "readline", "read",
    "write", "writestring", "writehexstring", "flushfile", "file", "filter", "status", "bytesavailable",
    "resetfile", "run", "setpagedevice", "currentpagedevice", "setobjectformat", "setpacking", "currentpacking",
    "handleerror", "setuserparams", "setsystemparams", "currentuserparams", "currentsystemparams", "setdevparams",
    "setvmthreshold", "setcachelimit", "setcacheparams", "setucacheparams",
    // Dibujo.
    "gsave", "grestore", "grestoreall", "initgraphics", "setlinewidth", "currentlinewidth", "setlinecap",
    "setlinejoin", "setmiterlimit", "setdash", "currentdash", "currentlinecap", "currentlinejoin",
    "currentmiterlimit", "setflat", "currentflat", "setstrokeadjust", "currentstrokeadjust", "setoverprint",
    "currentoverprint", "setgray", "currentgray", "setrgbcolor", "currentrgbcolor", "setcmykcolor",
    "currentcmykcolor", "sethsbcolor", "currenthsbcolor", "setcolorspace", "currentcolorspace", "setcolor",
    "currentcolor", "setpattern", "makepattern", "settransfer", "currenttransfer", "setcolortransfer",
    "currentcolortransfer", "setscreen", "currentscreen", "setcolorscreen", "currentcolorscreen", "sethalftone",
    "currenthalftone", "setblackgeneration", "currentblackgeneration", "setundercolorremoval",
    "currentundercolorremoval", "setcolorrendering", "setsmoothness", "setrenderingintent", "matrix",
    "identmatrix", "currentmatrix", "setmatrix", "defaultmatrix", "initmatrix", "concat", "translate", "scale",
    "rotate", "transform", "itransform", "dtransform", "idtransform", "concatmatrix", "invertmatrix", "newpath",
    "currentpoint", "moveto", "rmoveto", "lineto", "rlineto", "curveto", "rcurveto", "closepath", "arc", "arcn",
    "arct", "arcto", "flattenpath", "reversepath", "strokepath", "clippath", "pathbbox", "pathforall", "setbbox",
    "fill", "eofill", "stroke", "rectfill", "rectstroke", "rectclip", "rectappend", "clip", "eoclip", "initclip",
    "clipsave", "cliprestore", "erasepage", "showpage", "copypage", "shfill", "nulldevice",
    // Imágenes.
    "image", "imagemask", "colorimage",
    // Fuentes.
    "findfont", "scalefont", "makefont", "setfont", "currentfont", "rootfont", "selectfont", "definefont",
    "undefinefont", "show", "ashow", "widthshow", "awidthshow", "stringwidth", "xshow", "yshow", "xyshow", "kshow",
    "cshow", "glyphshow", "charpath", "setcachedevice", "setcachedevice2", "setcharwidth", "composefont", "eexec",
];

fn tipo() -> Fallo {
    Fallo::Error("typecheck")
}

fn rango() -> Fallo {
    Fallo::Error("rangecheck")
}

/// La forma en texto de un objeto, como `cvs`.
pub(super) fn texto(o: &Obj) -> String {
    match o {
        Obj::Entero(n) => n.to_string(),
        Obj::Real(r) => {
            let mut s = alloc::format!("{r}");
            if !s.contains(['.', 'e', 'n']) {
                s.push_str(".0");
            }
            s
        }
        Obj::Logico(b) => b.to_string(),
        Obj::Nombre(n, _) => n.to_string(),
        Obj::Cadena(c, _) => String::from_utf8_lossy(&c.copia()).into_owned(),
        Obj::Operador(n) => (*n).to_string(),
        _ => String::from("--nostringval--"),
    }
}

fn iguales(a: &Obj, b: &Obj) -> bool {
    if let (Some(x), Some(y)) = (a.numero(), b.numero()) {
        return x == y;
    }
    let letras = |o: &Obj| match o {
        Obj::Nombre(n, _) => Some(n.as_bytes().to_vec()),
        Obj::Cadena(c, _) => Some(c.copia()),
        _ => None,
    };
    if let (Some(x), Some(y)) = (letras(a), letras(b)) {
        return x == y;
    }
    match (a, b) {
        (Obj::Logico(x), Obj::Logico(y)) => x == y,
        (Obj::Lista(x, _), Obj::Lista(y, _)) => Rc::ptr_eq(&x.lista, &y.lista) && x.desde == y.desde && x.largo == y.largo,
        (Obj::Dicc(x), Obj::Dicc(y)) => Rc::ptr_eq(x, y),
        (Obj::Operador(x), Obj::Operador(y)) => x == y,
        (Obj::Fuente(x), Obj::Fuente(y)) => x == y,
        (Obj::Nulo, Obj::Nulo) | (Obj::Marca, Obj::Marca) => true,
        _ => false,
    }
}

impl Interprete<'_> {
    /// Llena el diccionario del sistema.
    pub(super) fn definir_sistema(&mut self, usuario: Dicc) {
        let estado = self.dicc(64).ok();
        let errordict = self.dicc(64).ok();
        let estandar = |latin: bool| -> Vec<Obj> {
            (0..256u32).map(|c| Obj::nombre(super::letras::de_codificacion(c, latin), false)).collect()
        };
        let (std, iso) = (self.lista(estandar(false)).ok(), self.lista(estandar(true)).ok());
        let mut s = self.sistema.borrow_mut();
        let mut poner = |n: &str, o: Obj| {
            s.mapa.insert(Clave::Nombre(n.into()), o);
        };
        for &n in OPERADORES {
            poner(n, Obj::Operador(n));
        }
        poner("true", Obj::Logico(true));
        poner("false", Obj::Logico(false));
        poner("null", Obj::Nulo);
        poner("userdict", Obj::Dicc(usuario));
        poner("globaldict", Obj::Dicc(self.global.clone()));
        poner("systemdict", Obj::Dicc(self.sistema.clone()));
        poner("$error", Obj::Dicc(self.errores.clone()));
        poner("FontDirectory", Obj::Dicc(self.fuentes_dicc.clone()));
        poner("GlobalFontDirectory", Obj::Dicc(self.fuentes_dicc.clone()));
        if let Some(d) = estado {
            poner("statusdict", Obj::Dicc(d));
        }
        if let Some(d) = errordict {
            poner("errordict", Obj::Dicc(d));
        }
        if let (Some(a), Some(b)) = (std, iso) {
            poner("StandardEncoding", Obj::Lista(a, false));
            poner("ISOLatin1Encoding", Obj::Lista(b, false));
        }
        poner("languagelevel", Obj::Entero(3));
        poner("version", Obj::Cadena(Cad::nueva(b"3010".to_vec()), false));
        poner("product", Obj::Cadena(Cad::nueva(b"Nuvarok".to_vec()), false));
        poner("revision", Obj::Entero(1));
        poner("serialnumber", Obj::Entero(0));
    }

    fn aritmetica(&mut self, entera: fn(i64, i64) -> Option<i64>, real: fn(f64, f64) -> f64) -> Hecho {
        let b = self.sacar()?;
        let a = self.sacar()?;
        if let (Obj::Entero(x), Obj::Entero(y)) = (&a, &b)
            && let Some(v) = entera(*x, *y)
        {
            return self.meter(Obj::Entero(v));
        }
        let (Some(x), Some(y)) = (a.numero(), b.numero()) else { return Err(tipo()) };
        self.meter(Obj::Real(real(x, y)))
    }

    fn una_real(&mut self, f: fn(f64) -> f64) -> Hecho {
        let x = self.numero()?;
        self.meter(Obj::Real(f(x)))
    }

    fn redondeo(&mut self, f: fn(f64) -> f64) -> Hecho {
        match self.sacar()? {
            Obj::Entero(n) => self.meter(Obj::Entero(n)),
            Obj::Real(r) => self.meter(Obj::Real(f(r))),
            _ => Err(tipo()),
        }
    }

    fn comparar(&mut self, f: fn(core::cmp::Ordering) -> bool) -> Hecho {
        let b = self.sacar()?;
        let a = self.sacar()?;
        let orden = match (&a, &b) {
            (Obj::Cadena(x, _), Obj::Cadena(y, _)) => x.copia().cmp(&y.copia()),
            _ => {
                let (Some(x), Some(y)) = (a.numero(), b.numero()) else { return Err(tipo()) };
                x.partial_cmp(&y).unwrap_or(core::cmp::Ordering::Equal)
            }
        };
        self.meter(Obj::Logico(f(orden)))
    }

    fn logica(&mut self, f: fn(i64, i64) -> i64) -> Hecho {
        let b = self.sacar()?;
        let a = self.sacar()?;
        match (a, b) {
            (Obj::Logico(x), Obj::Logico(y)) => self.meter(Obj::Logico(f(i64::from(x), i64::from(y)) != 0)),
            (Obj::Entero(x), Obj::Entero(y)) => self.meter(Obj::Entero(f(x, y))),
            _ => Err(tipo()),
        }
    }

    /// Junta lo que hay desde la última marca.
    fn hasta_la_marca(&mut self) -> Result<Vec<Obj>, Fallo> {
        let k = self.pila.iter().rposition(|o| matches!(o, Obj::Marca)).ok_or(Fallo::Error("unmatchedmark"))?;
        let v = self.pila.split_off(k + 1);
        self.pila.pop();
        Ok(v)
    }

    fn copiar(&mut self) -> Hecho {
        match self.sacar()? {
            Obj::Entero(n) => {
                let n = usize::try_from(n).map_err(|_| rango())?;
                if n > self.pila.len() {
                    return Err(Fallo::Error("stackunderflow"));
                }
                if self.pila.len() + n > super::OPERANDOS {
                    return Err(Fallo::Error("stackoverflow"));
                }
                let desde = self.pila.len() - n;
                self.pila.extend_from_within(desde..);
                Ok(())
            }
            Obj::Dicc(destino) => {
                let origen = self.un_dicc()?;
                let pares: Vec<_> = origen.borrow().mapa.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                destino.borrow_mut().mapa.extend(pares);
                self.meter(Obj::Dicc(destino))
            }
            Obj::Lista(destino, x) => {
                let Obj::Lista(origen, _) = self.sacar()? else { return Err(tipo()) };
                if origen.largo > destino.largo {
                    return Err(rango());
                }
                for (i, o) in origen.copia().into_iter().enumerate() {
                    destino.poner(i, o);
                }
                let tramo = destino.tramo(0, origen.largo).ok_or_else(rango)?;
                self.meter(Obj::Lista(tramo, x))
            }
            Obj::Cadena(destino, x) => {
                let Obj::Cadena(origen, _) = self.sacar()? else { return Err(tipo()) };
                if !destino.poner(0, &origen.copia()) {
                    return Err(rango());
                }
                let tramo = destino.tramo(0, origen.largo).ok_or_else(rango)?;
                self.meter(Obj::Cadena(tramo, x))
            }
            _ => Err(tipo()),
        }
    }

    fn obtener(&mut self) -> Hecho {
        let k = self.sacar()?;
        let v = match self.sacar()? {
            Obj::Lista(a, _) => {
                let i = k.numero().ok_or_else(tipo)?;
                a.en(i as usize).filter(|_| i >= 0.0).ok_or_else(rango)?
            }
            Obj::Cadena(c, _) => {
                let i = k.numero().ok_or_else(tipo)?;
                let b = c.copia().get(i as usize).copied().filter(|_| i >= 0.0).ok_or_else(rango)?;
                Obj::Entero(i64::from(b))
            }
            d @ (Obj::Dicc(_) | Obj::Fuente(_)) => {
                self.meter(d)?;
                let d = self.un_dicc()?;
                let k = k.clave().ok_or_else(tipo)?;
                let v = d.borrow().mapa.get(&k).cloned();
                v.ok_or(Fallo::Error("undefined"))?
            }
            _ => return Err(tipo()),
        };
        self.meter(v)
    }

    fn poner_en(&mut self) -> Hecho {
        let v = self.sacar()?;
        let k = self.sacar()?;
        match self.sacar()? {
            Obj::Lista(a, _) => {
                let i = k.numero().filter(|&i| i >= 0.0).ok_or_else(rango)?;
                if a.poner(i as usize, v) { Ok(()) } else { Err(rango()) }
            }
            Obj::Cadena(c, _) => {
                let i = k.numero().filter(|&i| i >= 0.0).ok_or_else(rango)?;
                let b = v.numero().ok_or_else(tipo)?;
                if c.poner(i as usize, &[b as i64 as u8]) { Ok(()) } else { Err(rango()) }
            }
            d @ (Obj::Dicc(_) | Obj::Fuente(_)) => {
                self.meter(d)?;
                let d = self.un_dicc()?;
                let k = k.clave().ok_or_else(tipo)?;
                d.borrow_mut().mapa.insert(k, v);
                Ok(())
            }
            _ => Err(tipo()),
        }
    }

    fn para_todo(&mut self) -> Hecho {
        let proc = self.procedimiento()?;
        let (cosas, de_a) = match self.sacar()? {
            Obj::Lista(a, _) => (a.copia(), 1),
            Obj::Cadena(c, _) => (c.copia().into_iter().map(|b| Obj::Entero(i64::from(b))).collect(), 1),
            d @ (Obj::Dicc(_) | Obj::Fuente(_)) => {
                self.meter(d)?;
                let d = self.un_dicc()?;
                let pares = d
                    .borrow()
                    .mapa
                    .iter()
                    .flat_map(|(k, v)| {
                        let k = match k {
                            Clave::Nombre(n) => Obj::Nombre(n.clone(), false),
                            Clave::Entero(n) => Obj::Entero(*n),
                        };
                        [k, v.clone()]
                    })
                    .collect();
                (pares, 2)
            }
            _ => return Err(tipo()),
        };
        self.apilar(Marco::ParaTodo { cosas, de_a, i: 0, proc })
    }

    fn salir(&mut self) -> Hecho {
        while let Some(m) = self.ejec.pop() {
            match m {
                Marco::Para { .. } | Marco::Repetir { .. } | Marco::Bucle(_) | Marco::ParaTodo { .. } => return Ok(()),
                Marco::Parada => break,
                _ => {}
            }
        }
        Err(Fallo::Error("invalidexit"))
    }

    fn atar(&mut self, a: &Arr, hondura: u32) {
        if hondura > 32 {
            return;
        }
        for i in 0..a.largo {
            match a.en(i) {
                Some(Obj::Nombre(n, true)) => {
                    if let Some((_, Obj::Operador(op))) = self.buscar(&Clave::Nombre(n)) {
                        a.poner(i, Obj::Operador(op));
                    }
                }
                Some(Obj::Lista(b, true)) => self.atar(&b, hondura + 1),
                _ => {}
            }
        }
    }

    fn filtrar(&mut self) -> Hecho {
        let nombre = match self.sacar()? {
            Obj::Nombre(n, _) => n,
            _ => return Err(tipo()),
        };
        let mut fin = (Vec::new(), 0usize);
        if &*nombre == "SubFileDecode" {
            match self.sacar()? {
                Obj::Dicc(d) => {
                    let d = d.borrow();
                    if let Some(Obj::Cadena(c, _)) = d.mapa.get(&Clave::Nombre("EODString".into())) {
                        fin.0 = c.copia();
                    }
                    fin.1 = d.mapa.get(&Clave::Nombre("EODCount".into())).and_then(Obj::numero).unwrap_or(0.0) as usize;
                }
                Obj::Cadena(c, _) => {
                    fin.0 = c.copia();
                    fin.1 = self.natural()?;
                }
                _ => return Err(tipo()),
            }
        }
        let mut origen = self.sacar()?;
        if let Obj::Dicc(d) = &origen {
            if d.borrow().mapa.get(&Clave::Nombre("Predictor".into())).and_then(Obj::numero).unwrap_or(1.0) > 1.0 {
                self.avisar("un filtro de PostScript con predictor, que no se aplica");
            }
            origen = self.sacar()?;
        }
        let origen = match origen {
            Obj::Archivo(f, _) => f,
            Obj::Cadena(c, _) => Fichero::datos(Rc::new(c.copia())),
            _ => return Err(Fallo::Error("undefinedfilename")),
        };
        self.gastar(64)?;
        self.meter(Obj::Archivo(Fichero::filtro(origen, &nombre, fin), false))
    }

    fn un_archivo(&mut self) -> Result<Rc<Fichero>, Fallo> {
        match self.sacar()? {
            Obj::Archivo(f, _) => Ok(f),
            _ => Err(tipo()),
        }
    }

    fn una_cadena(&mut self) -> Result<Cad, Fallo> {
        match self.sacar()? {
            Obj::Cadena(c, _) => Ok(c),
            _ => Err(tipo()),
        }
    }

    pub(super) fn basico(&mut self, n: &'static str) -> Option<Hecho> {
        Some(match n {
            "pop" => self.sacar().map(drop),
            "exch" => {
                let k = self.pila.len();
                if k < 2 {
                    Err(Fallo::Error("stackunderflow"))
                } else {
                    self.pila.swap(k - 1, k - 2);
                    Ok(())
                }
            }
            "dup" => match self.pila.last().cloned() {
                Some(o) => self.meter(o),
                None => Err(Fallo::Error("stackunderflow")),
            },
            "copy" => self.copiar(),
            "index" => self.natural().and_then(|k| {
                let o = self.pila.len().checked_sub(k.saturating_add(1)).and_then(|i| self.pila.get(i)).cloned();
                self.meter(o.ok_or_else(rango)?)
            }),
            "roll" => self.entero().and_then(|j| {
                let k = self.natural()?;
                let largo = self.pila.len();
                if k > largo {
                    return Err(Fallo::Error("stackunderflow"));
                }
                if k > 0 {
                    self.pila[largo - k..].rotate_right(j.rem_euclid(k as i64) as usize);
                }
                Ok(())
            }),
            "clear" => {
                self.pila.clear();
                Ok(())
            }
            "count" => self.meter(Obj::Entero(self.pila.len() as i64)),
            "mark" | "[" | "<<" => self.meter(Obj::Marca),
            "cleartomark" => self.hasta_la_marca().map(drop),
            "counttomark" => match self.pila.iter().rposition(|o| matches!(o, Obj::Marca)) {
                Some(k) => self.meter(Obj::Entero((self.pila.len() - k - 1) as i64)),
                None => Err(Fallo::Error("unmatchedmark")),
            },
            "]" => self.hasta_la_marca().and_then(|v| {
                let a = self.lista(v)?;
                self.meter(Obj::Lista(a, false))
            }),
            ">>" => self.hasta_la_marca().and_then(|v| {
                if v.len() % 2 != 0 {
                    return Err(rango());
                }
                let d = self.dicc(v.len() / 2)?;
                for par in v.chunks_exact(2) {
                    let k = par[0].clave().ok_or_else(tipo)?;
                    d.borrow_mut().mapa.insert(k, par[1].clone());
                }
                self.meter(Obj::Dicc(d))
            }),
            "add" => self.aritmetica(i64::checked_add, |a, b| a + b),
            "sub" => self.aritmetica(i64::checked_sub, |a, b| a - b),
            "mul" => self.aritmetica(i64::checked_mul, |a, b| a * b),
            "max" => self.aritmetica(|a, b| Some(a.max(b)), f64::max),
            "min" => self.aritmetica(|a, b| Some(a.min(b)), f64::min),
            "div" => self.numeros::<2>().and_then(|[a, b]| {
                if b == 0.0 { Err(Fallo::Error("undefinedresult")) } else { self.meter(Obj::Real(a / b)) }
            }),
            "idiv" | "mod" => self.entero().and_then(|b| {
                let a = self.entero()?;
                let v = if n == "idiv" { a.checked_div(b) } else { a.checked_rem(b) };
                self.meter(Obj::Entero(v.ok_or(Fallo::Error("undefinedresult"))?))
            }),
            "neg" => match self.sacar() {
                Ok(Obj::Entero(v)) => self.meter(Obj::Entero(v.saturating_neg())),
                Ok(Obj::Real(v)) => self.meter(Obj::Real(-v)),
                Ok(_) => Err(tipo()),
                Err(e) => Err(e),
            },
            "abs" => match self.sacar() {
                Ok(Obj::Entero(v)) => self.meter(Obj::Entero(v.saturating_abs())),
                Ok(Obj::Real(v)) => self.meter(Obj::Real(absoluto(v))),
                Ok(_) => Err(tipo()),
                Err(e) => Err(e),
            },
            "ceiling" => self.redondeo(techo),
            "floor" => self.redondeo(piso),
            "round" => self.redondeo(|v| piso(v + 0.5)),
            "truncate" => self.redondeo(truncar),
            "sqrt" => self.una_real(raiz),
            "ln" => self.una_real(logaritmo),
            "log" => self.una_real(|v| logaritmo(v) / core::f64::consts::LN_10),
            "sin" => self.una_real(|v| seno(v * core::f64::consts::PI / 180.0)),
            "cos" => self.una_real(|v| coseno(v * core::f64::consts::PI / 180.0)),
            "atan" => self.numeros::<2>().and_then(|[a, b]| {
                let g = arcotangente2(a, b) * 180.0 / core::f64::consts::PI;
                self.meter(Obj::Real(if g < 0.0 { g + 360.0 } else { g }))
            }),
            "exp" => self.numeros::<2>().and_then(|[a, b]| {
                let v = if a == core::f64::consts::E { exponencial(b) } else { potencia(a, b) };
                self.meter(Obj::Real(v))
            }),
            "rand" => {
                self.azar = self.azar.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                self.meter(Obj::Entero(i64::from(self.azar >> 1)))
            }
            "srand" => self.entero().map(|v| self.azar = v as u32),
            "rrand" => self.meter(Obj::Entero(i64::from(self.azar))),
            "eq" | "ne" => self.sacar().and_then(|b| {
                let a = self.sacar()?;
                self.meter(Obj::Logico(iguales(&a, &b) == (n == "eq")))
            }),
            "gt" => self.comparar(|o| o.is_gt()),
            "ge" => self.comparar(|o| o.is_ge()),
            "lt" => self.comparar(|o| o.is_lt()),
            "le" => self.comparar(|o| o.is_le()),
            "and" => self.logica(|a, b| a & b),
            "or" => self.logica(|a, b| a | b),
            "xor" => self.logica(|a, b| a ^ b),
            "not" => match self.sacar() {
                Ok(Obj::Logico(b)) => self.meter(Obj::Logico(!b)),
                Ok(Obj::Entero(v)) => self.meter(Obj::Entero(!v)),
                Ok(_) => Err(tipo()),
                Err(e) => Err(e),
            },
            "bitshift" => self.entero().and_then(|d| {
                let v = self.entero()?;
                let r = if d >= 0 {
                    v.wrapping_shl(d.min(63) as u32)
                } else {
                    ((v as u32) >> d.unsigned_abs().min(31)) as i64
                };
                self.meter(Obj::Entero(r))
            }),
            "type" => self.sacar().and_then(|o| self.meter(Obj::nombre(o.tipo(), true))),
            "cvx" => self.sacar().and_then(|o| self.meter(o.con_ejecucion(true))),
            "cvlit" => self.sacar().and_then(|o| self.meter(o.con_ejecucion(false))),
            "xcheck" => self.sacar().and_then(|o| self.meter(Obj::Logico(o.ejecutable()))),
            "executeonly" | "noaccess" | "readonly" => Ok(()),
            "rcheck" | "wcheck" => self.sacar().and_then(|_| self.meter(Obj::Logico(true))),
            "cvi" | "cvr" => self.sacar().and_then(|o| {
                let v = match &o {
                    Obj::Cadena(c, _) => {
                        let t = String::from_utf8_lossy(&c.copia()).into_owned();
                        t.trim().parse::<f64>().map_err(|_| tipo())?
                    }
                    o => o.numero().ok_or_else(tipo)?,
                };
                self.meter(if n == "cvi" { Obj::Entero(truncar(v) as i64) } else { Obj::Real(v) })
            }),
            "cvn" => self.sacar().and_then(|o| match o {
                Obj::Cadena(c, x) => self.meter(Obj::Nombre(String::from_utf8_lossy(&c.copia()).into(), x)),
                _ => Err(tipo()),
            }),
            "cvs" => self.una_cadena().and_then(|c| {
                let o = self.sacar()?;
                let t = texto(&o);
                if !c.poner(0, t.as_bytes()) {
                    return Err(rango());
                }
                let tramo = c.tramo(0, t.len()).ok_or_else(rango)?;
                self.meter(Obj::Cadena(tramo, false))
            }),
            "cvrs" => self.una_cadena().and_then(|c| {
                let base = self.entero()?.clamp(2, 36) as u32;
                let v = self.numero()?;
                let t = if base == 10 {
                    texto(&Obj::Entero(v as i64))
                } else {
                    let mut x = v as i64 as u32;
                    let mut cifras = Vec::new();
                    loop {
                        cifras.push(char::from_digit(x % base, base).unwrap_or('0').to_ascii_uppercase() as u8);
                        x /= base;
                        if x == 0 {
                            break;
                        }
                    }
                    cifras.reverse();
                    String::from_utf8_lossy(&cifras).into_owned()
                };
                if !c.poner(0, t.as_bytes()) {
                    return Err(rango());
                }
                let tramo = c.tramo(0, t.len()).ok_or_else(rango)?;
                self.meter(Obj::Cadena(tramo, false))
            }),
            "array" => self.natural().and_then(|k| {
                if k > 1 << 20 {
                    return Err(Fallo::Error("limitcheck"));
                }
                let a = self.lista(alloc::vec![Obj::Nulo; k])?;
                self.meter(Obj::Lista(a, false))
            }),
            "packedarray" => self.natural().and_then(|k| {
                if k > self.pila.len() {
                    return Err(Fallo::Error("stackunderflow"));
                }
                let v = self.pila.split_off(self.pila.len() - k);
                let a = self.lista(v)?;
                self.meter(Obj::Lista(a, false))
            }),
            "string" => self.natural().and_then(|k| {
                if k > 1 << 24 {
                    return Err(Fallo::Error("limitcheck"));
                }
                let c = self.cadena(alloc::vec![0; k])?;
                self.meter(c)
            }),
            "length" => self.sacar().and_then(|o| {
                let k = match o {
                    Obj::Lista(a, _) => a.largo,
                    Obj::Cadena(c, _) => c.largo,
                    Obj::Nombre(n, _) => n.len(),
                    d @ (Obj::Dicc(_) | Obj::Fuente(_)) => {
                        self.meter(d)?;
                        self.un_dicc()?.borrow().mapa.len()
                    }
                    _ => return Err(tipo()),
                };
                self.meter(Obj::Entero(k as i64))
            }),
            "get" => self.obtener(),
            "put" => self.poner_en(),
            "getinterval" => self.natural().and_then(|k| {
                let desde = self.natural()?;
                match self.sacar()? {
                    Obj::Lista(a, x) => self.meter(Obj::Lista(a.tramo(desde, k).ok_or_else(rango)?, x)),
                    Obj::Cadena(c, x) => self.meter(Obj::Cadena(c.tramo(desde, k).ok_or_else(rango)?, x)),
                    _ => Err(tipo()),
                }
            }),
            "putinterval" => self.sacar().and_then(|o| {
                let desde = self.natural()?;
                match (self.sacar()?, o) {
                    (Obj::Lista(a, _), Obj::Lista(b, _)) => {
                        if desde.checked_add(b.largo).is_none_or(|f| f > a.largo) {
                            return Err(rango());
                        }
                        for (i, v) in b.copia().into_iter().enumerate() {
                            a.poner(desde + i, v);
                        }
                        Ok(())
                    }
                    (Obj::Cadena(a, _), Obj::Cadena(b, _)) => {
                        if a.poner(desde, &b.copia()) { Ok(()) } else { Err(rango()) }
                    }
                    _ => Err(tipo()),
                }
            }),
            "forall" => self.para_todo(),
            "aload" => self.sacar().and_then(|o| match o {
                Obj::Lista(a, x) => {
                    for v in a.copia() {
                        self.meter(v)?;
                    }
                    self.meter(Obj::Lista(a, x))
                }
                _ => Err(tipo()),
            }),
            "astore" => self.sacar().and_then(|o| match o {
                Obj::Lista(a, x) => {
                    if a.largo > self.pila.len() {
                        return Err(Fallo::Error("stackunderflow"));
                    }
                    let v = self.pila.split_off(self.pila.len() - a.largo);
                    for (i, v) in v.into_iter().enumerate() {
                        a.poner(i, v);
                    }
                    self.meter(Obj::Lista(a, x))
                }
                _ => Err(tipo()),
            }),
            "search" | "anchorsearch" => self.una_cadena().and_then(|que| {
                let donde = self.una_cadena()?;
                let (d, q) = (donde.copia(), que.copia());
                let en = if n == "anchorsearch" {
                    d.starts_with(&q).then_some(0)
                } else if q.is_empty() {
                    Some(0)
                } else {
                    d.windows(q.len()).position(|w| w == q)
                };
                let Some(en) = en else {
                    self.meter(Obj::Cadena(donde, false))?;
                    return self.meter(Obj::Logico(false));
                };
                let tras = en + q.len();
                let parte = |desde, k| donde.tramo(desde, k).ok_or_else(rango);
                self.meter(Obj::Cadena(parte(tras, d.len() - tras)?, false))?;
                self.meter(Obj::Cadena(parte(en, q.len())?, false))?;
                if n == "search" {
                    self.meter(Obj::Cadena(parte(0, en)?, false))?;
                }
                self.meter(Obj::Logico(true))
            }),
            "token" => self.sacar().and_then(|o| {
                let (f, cadena) = match o {
                    Obj::Cadena(c, _) => (Fichero::datos(Rc::new(c.copia())), Some(c)),
                    Obj::Archivo(f, _) => (f, None),
                    _ => return Err(tipo()),
                };
                let t = match ficha(&f).map_err(Fallo::Grave)? {
                    None => None,
                    Some(Ficha::Objeto(o)) => Some(o),
                    Some(Ficha::Abre) => Some(self.leer_procedimiento(&f, 0)?),
                    Some(Ficha::Cierra) => return Err(Fallo::Error("syntaxerror")),
                };
                if let (Some(c), Some(_)) = (cadena, &t) {
                    let p = f.pos.get().min(c.largo);
                    self.meter(Obj::Cadena(c.tramo(p, c.largo - p).ok_or_else(rango)?, false))?;
                }
                match t {
                    Some(t) => {
                        self.meter(t)?;
                        self.meter(Obj::Logico(true))
                    }
                    None => self.meter(Obj::Logico(false)),
                }
            }),
            "dict" => self.natural().and_then(|k| {
                let d = self.dicc(k)?;
                self.meter(Obj::Dicc(d))
            }),
            "maxlength" => self.un_dicc().and_then(|d| {
                let d = d.borrow();
                let v = d.capacidad.max(d.mapa.len()) as i64;
                self.meter(Obj::Entero(v))
            }),
            "begin" => self.un_dicc().and_then(|d| {
                if self.dicts.len() >= 256 {
                    return Err(Fallo::Error("dictstackoverflow"));
                }
                self.dicts.push(d);
                Ok(())
            }),
            "end" => {
                if self.dicts.len() <= 3 {
                    Err(Fallo::Error("dictstackunderflow"))
                } else {
                    self.dicts.pop();
                    Ok(())
                }
            }
            "def" => self.sacar().and_then(|v| {
                let k = self.sacar()?.clave().ok_or_else(tipo)?;
                if let Some(d) = self.dicts.last() {
                    d.borrow_mut().mapa.insert(k, v);
                }
                Ok(())
            }),
            "load" => self.sacar().and_then(|k| {
                let k = k.clave().ok_or_else(tipo)?;
                let v = self.buscar(&k).ok_or(Fallo::Error("undefined"))?.1;
                self.meter(v)
            }),
            "store" => self.sacar().and_then(|v| {
                let k = self.sacar()?.clave().ok_or_else(tipo)?;
                let d = self.buscar(&k).map(|(d, _)| d).or_else(|| self.dicts.last().cloned());
                if let Some(d) = d {
                    d.borrow_mut().mapa.insert(k, v);
                }
                Ok(())
            }),
            "where" => self.sacar().and_then(|k| {
                let k = k.clave().ok_or_else(tipo)?;
                match self.buscar(&k) {
                    Some((d, _)) => {
                        self.meter(Obj::Dicc(d))?;
                        self.meter(Obj::Logico(true))
                    }
                    None => self.meter(Obj::Logico(false)),
                }
            }),
            "known" => self.sacar().and_then(|k| {
                let d = self.un_dicc()?;
                let k = k.clave().ok_or_else(tipo)?;
                let v = d.borrow().mapa.contains_key(&k);
                self.meter(Obj::Logico(v))
            }),
            "undef" => self.sacar().and_then(|k| {
                let d = self.un_dicc()?;
                let k = k.clave().ok_or_else(tipo)?;
                d.borrow_mut().mapa.remove(&k);
                Ok(())
            }),
            "currentdict" => match self.dicts.last().cloned() {
                Some(d) => self.meter(Obj::Dicc(d)),
                None => Err(Fallo::Error("dictstackunderflow")),
            },
            "countdictstack" => self.meter(Obj::Entero(self.dicts.len() as i64)),
            "dictstack" => self.sacar().and_then(|o| match o {
                Obj::Lista(a, x) => {
                    let n = self.dicts.len().min(a.largo);
                    for (i, d) in self.dicts.iter().take(n).enumerate() {
                        a.poner(i, Obj::Dicc(d.clone()));
                    }
                    self.meter(Obj::Lista(a.tramo(0, n).ok_or_else(rango)?, x))
                }
                _ => Err(tipo()),
            }),
            "cleardictstack" => {
                self.dicts.truncate(3);
                Ok(())
            }
            "exec" => self.sacar().and_then(|o| self.ejecutar(o)),
            "if" => self.procedimiento().and_then(|p| if self.logico()? { self.ejecutar(p) } else { Ok(()) }),
            "ifelse" => self.procedimiento().and_then(|no| {
                let si = self.procedimiento()?;
                let p = if self.logico()? { si } else { no };
                self.ejecutar(p)
            }),
            "for" => self.procedimiento().and_then(|proc| {
                let fin = self.numero()?;
                let paso = self.sacar()?;
                let i = self.sacar()?;
                let enteros = matches!((&i, &paso), (Obj::Entero(_), Obj::Entero(_)));
                let (i, paso) = (i.numero().ok_or_else(tipo)?, paso.numero().ok_or_else(tipo)?);
                self.apilar(Marco::Para { i, paso, fin, enteros, proc })
            }),
            "repeat" => self.procedimiento().and_then(|proc| {
                let quedan = self.entero()?;
                self.apilar(Marco::Repetir { quedan, proc })
            }),
            "loop" => self.procedimiento().and_then(|p| self.apilar(Marco::Bucle(p))),
            "exit" => self.salir(),
            "stopped" => self.sacar().and_then(|o| {
                self.apilar(Marco::Parada)?;
                self.ejecutar(o)
            }),
            "stop" => self.parar(0, None),
            "countexecstack" => self.meter(Obj::Entero(self.ejec.len() as i64)),
            "execstack" => Ok(()),
            "quit" => Err(Fallo::Fin),
            "start" => Ok(()),
            "save" => {
                let marca = self.guardar_graficos();
                self.meter(Obj::Guardado(marca))
            }
            "restore" => self.sacar().and_then(|o| match o {
                Obj::Guardado(marca) => {
                    self.restaurar_graficos(marca);
                    Ok(())
                }
                _ => Err(tipo()),
            }),
            "vmstatus" => self
                .meter(Obj::Entero(1))
                .and_then(|()| self.meter(Obj::Entero(self.memoria as i64)))
                .and_then(|()| self.meter(Obj::Entero(super::MEMORIA as i64))),
            "vmreclaim" | "setglobal" | "setpacking" | "setobjectformat" | "setuserparams" | "setsystemparams"
            | "setvmthreshold" | "setcachelimit" | "setucacheparams" => self.sacar().map(drop),
            "setdevparams" => self.sacar().and_then(|_| self.sacar().map(drop)),
            "setcacheparams" => self.hasta_la_marca().map(drop),
            "currentglobal" | "currentpacking" => self.meter(Obj::Logico(false)),
            "gcheck" => self.sacar().and_then(|_| self.meter(Obj::Logico(false))),
            "currentuserparams" | "currentsystemparams" | "currentpagedevice" => self.dicc(8).and_then(|d| {
                if n == "currentpagedevice" {
                    let (w, h) = self.pagina;
                    let a = self.lista(alloc::vec![Obj::Real(w), Obj::Real(h)])?;
                    d.borrow_mut().mapa.insert(Clave::Nombre("PageSize".into()), Obj::Lista(a, false));
                }
                self.meter(Obj::Dicc(d))
            }),
            "usertime" | "realtime" => self.meter(Obj::Entero((self.pasos / 1000) as i64)),
            "findresource" => self.sacar().and_then(|categoria| {
                let nombre = self.sacar()?;
                self.buscar_recurso(&categoria, &nombre)
            }),
            "defineresource" => self.sacar().and_then(|categoria| {
                let cosa = self.sacar()?;
                let nombre = self.sacar()?;
                self.definir_recurso(&categoria, &nombre, cosa)
            }),
            "resourcestatus" => self.sacar().and_then(|_| {
                self.sacar()?;
                self.meter(Obj::Logico(false))
            }),
            "resourceforall" => self.sacar().and_then(|_| {
                self.sacar()?;
                self.sacar()?;
                self.sacar().map(drop)
            }),
            "undefineresource" => self.sacar().and_then(|_| self.sacar().map(drop)),
            "findencoding" => self.sacar().and_then(|k| {
                let k = k.clave().ok_or_else(tipo)?;
                let v = self.buscar(&k).ok_or(Fallo::Error("undefinedresource"))?.1;
                self.meter(v)
            }),
            "bind" => match self.pila.last().cloned() {
                Some(Obj::Lista(a, _)) => {
                    self.atar(&a, 0);
                    Ok(())
                }
                Some(_) => Ok(()),
                None => Err(Fallo::Error("stackunderflow")),
            },
            "print" | "=" | "==" => self.sacar().map(drop),
            "stack" | "pstack" | "flush" | "handleerror" => Ok(()),
            "currentfile" => match self.archivo_actual() {
                Some(f) => self.meter(Obj::Archivo(f, false)),
                None => Err(Fallo::Error("invalidfileaccess")),
            },
            "closefile" => self.un_archivo().map(|f| {
                // Cerrar el programa es acabarlo.
                if let Ok(d) = f.contenido() {
                    f.pos.set(d.len());
                }
            }),
            "flushfile" => self.un_archivo().map(|f| {
                if let Ok(d) = f.contenido() {
                    f.pos.set(d.len());
                }
            }),
            "resetfile" => self.un_archivo().map(drop),
            "status" => self.sacar().and_then(|_| self.meter(Obj::Logico(true))),
            "bytesavailable" => self.un_archivo().and_then(|_| self.meter(Obj::Entero(-1))),
            "file" | "run" => Err(Fallo::Error("invalidfileaccess")),
            "write" | "writestring" | "writehexstring" => self.sacar().and_then(|_| self.sacar().map(drop)),
            "read" => self.un_archivo().and_then(|f| match f.byte().map_err(Fallo::Grave)? {
                Some(b) => {
                    self.meter(Obj::Entero(i64::from(b)))?;
                    self.meter(Obj::Logico(true))
                }
                None => self.meter(Obj::Logico(false)),
            }),
            "readstring" | "readhexstring" | "readline" => self.una_cadena().and_then(|c| {
                let f = self.un_archivo()?;
                let mut v = Vec::new();
                let mut lleno = true;
                if n == "readstring" {
                    v = f.leer(c.largo).map_err(Fallo::Grave)?;
                    lleno = v.len() == c.largo;
                } else if n == "readhexstring" {
                    let mut alto = None;
                    while v.len() < c.largo {
                        let Some(b) = f.byte().map_err(Fallo::Grave)? else {
                            lleno = false;
                            break;
                        };
                        let Some(d) = char::from(b).to_digit(16) else { continue };
                        match alto.take() {
                            None => alto = Some(d),
                            Some(a) => v.push((a << 4 | d) as u8),
                        }
                    }
                } else {
                    loop {
                        match f.byte().map_err(Fallo::Grave)? {
                            Some(10) => break,
                            Some(13) => {
                                let p = f.pos.get();
                                if f.contenido().map_err(Fallo::Grave)?.get(p) == Some(&10) {
                                    f.pos.set(p + 1);
                                }
                                break;
                            }
                            Some(b) => {
                                if v.len() >= c.largo {
                                    return Err(rango());
                                }
                                v.push(b);
                            }
                            None => {
                                lleno = false;
                                break;
                            }
                        }
                    }
                }
                c.poner(0, &v);
                let tramo = c.tramo(0, v.len()).ok_or_else(rango)?;
                self.meter(Obj::Cadena(tramo, false))?;
                self.meter(Obj::Logico(lleno))
            }),
            "filter" => self.filtrar(),
            "setpagedevice" => self.un_dicc().and_then(|d| {
                let medidas = d.borrow().mapa.get(&Clave::Nombre("PageSize".into())).cloned();
                if let Some(o) = medidas
                    && let [w, h] = Self::numeros_de(&o)?[..]
                    && w >= 10.0
                    && h >= 10.0
                {
                    self.pagina = (w.min(20_000.0), h.min(20_000.0));
                    self.empezar_hoja();
                }
                Ok(())
            }),
            _ => return None,
        })
    }

    fn buscar_recurso(&mut self, categoria: &Obj, nombre: &Obj) -> Hecho {
        let categoria = texto(categoria);
        match categoria.as_str() {
            "Font" => {
                self.meter(nombre.clone())?;
                self.operador("findfont")
            }
            "ProcSet" => {
                // Ninguno viene hecho: solo los que el documento haya definido.
                let k = Clave::Nombre(alloc::format!("ProcSet/{}", texto(nombre)).into());
                let v = self.global.borrow().mapa.get(&k).cloned();
                self.meter(v.ok_or(Fallo::Error("undefinedresource"))?)
            }
            "Encoding" => {
                let k = nombre.clave().ok_or_else(tipo)?;
                let v = self.buscar(&k).ok_or(Fallo::Error("undefinedresource"))?.1;
                self.meter(v)
            }
            c => {
                let k = Clave::Nombre(alloc::format!("{c}/{}", texto(nombre)).into());
                let v = self.global.borrow().mapa.get(&k).cloned();
                self.meter(v.ok_or(Fallo::Error("undefinedresource"))?)
            }
        }
    }

    fn definir_recurso(&mut self, categoria: &Obj, nombre: &Obj, cosa: Obj) -> Hecho {
        let categoria = texto(categoria);
        if categoria == "Font" {
            self.meter(nombre.clone())?;
            self.meter(cosa)?;
            return self.operador("definefont");
        }
        let k = Clave::Nombre(alloc::format!("{categoria}/{}", texto(nombre)).into());
        self.global.borrow_mut().mapa.insert(k, cosa.clone());
        self.meter(cosa)
    }
}
