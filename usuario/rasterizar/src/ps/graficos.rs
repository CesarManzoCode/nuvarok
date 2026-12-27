//! El estado gráfico, las matrices, los caminos, el color y la pintura
//! (PostScript Language Reference, capítulos 4 y 8). El camino se guarda ya en
//! coordenadas de la hoja.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use super::objetos::{Cad, Clave, Dicc, Obj};
use super::{Fallo, Hecho, Interprete};
use crate::camino::{Camino, Extremo, Matriz, Pluma, Tramo, Union, trazar};
use crate::color;
use crate::lienzo::{Mezcla, Recorte, Regla, Tinta, gris_de};
use crate::numeros::{absoluto, arcotangente2, coseno, raiz, seno};

const ESTADOS: usize = 512;
const PI: f64 = core::f64::consts::PI;

#[derive(Clone)]
pub enum Espacio {
    Gris,
    Rgb,
    Cmyk,
    Indexado { base: Box<Espacio>, maximo: usize, tabla: Cad },
    /// `Separation` y `DeviceN`: el tinte es un procedimiento.
    Tinta { n: usize, alterno: Box<Espacio>, tinte: Obj },
    Patron,
}

impl Espacio {
    pub fn componentes(&self) -> usize {
        match self {
            Espacio::Gris | Espacio::Indexado { .. } | Espacio::Patron => 1,
            Espacio::Rgb => 3,
            Espacio::Cmyk => 4,
            Espacio::Tinta { n, .. } => *n,
        }
    }
}

#[derive(Clone)]
pub struct Grafico {
    pub ctm: Matriz,
    inicial: Matriz,
    pub camino: Camino,
    pub recorte: Recorte,
    recorte_inicial: Recorte,
    pub espacio: Espacio,
    componentes: Vec<f64>,
    pub rgb: [u8; 3],
    pub pluma: Pluma,
    plano: f64,
    /// La fuente actual (su diccionario).
    pub letra: Option<Dicc>,
    pila_de_recortes: Vec<Recorte>,
}

impl Grafico {
    pub fn nuevo(m: Matriz, todo: Recorte) -> Grafico {
        Grafico {
            ctm: m,
            inicial: m,
            camino: Camino::default(),
            recorte: todo.clone(),
            recorte_inicial: todo,
            espacio: Espacio::Gris,
            componentes: alloc::vec![0.0],
            rgb: [0, 0, 0],
            pluma: Pluma::default(),
            plano: 1.0,
            letra: None,
            pila_de_recortes: Vec::new(),
        }
    }

    /// `initgraphics`; la fuente se queda.
    pub fn reiniciar(&mut self, m: Matriz, todo: Recorte) {
        let letra = self.letra.take();
        *self = Grafico::nuevo(m, todo);
        self.letra = letra;
    }

    pub fn tinta(&self) -> Tinta {
        Tinta { color: self.rgb, opacidad: 255, mezcla: Mezcla::Normal }
    }

    /// El punto actual en coordenadas del usuario.
    pub fn punto(&self) -> Result<(f64, f64), Fallo> {
        let (x, y) = self.camino.actual.ok_or(Fallo::Error("nocurrentpoint"))?;
        let i = self.ctm.inversa().ok_or(Fallo::Error("undefinedresult"))?;
        Ok(i.aplicar(x, y))
    }
}

/// Añade a `camino` un trozo ya en la hoja, siguiendo desde donde está.
pub fn anexar(camino: &mut Camino, trozo: &Camino, seguir: bool) {
    for (k, t) in trozo.tramos().iter().enumerate() {
        match *t {
            Tramo::Mover(x, y) => {
                if !(seguir && k == 0) {
                    camino.mover(x, y);
                }
            }
            Tramo::Linea(x, y) => camino.linea(x, y),
            Tramo::Curva(a, b, c, d, e, f) => camino.curva(a, b, c, d, e, f),
            Tramo::Cerrar => camino.cerrar(),
        }
    }
}

fn matriz_de(o: &Obj) -> Result<Matriz, Fallo> {
    match Interprete::numeros_de(o)?[..] {
        [a, b, c, d, e, f] => Ok(Matriz::nueva(a, b, c, d, e, f)),
        _ => Err(Fallo::Error("rangecheck")),
    }
}

fn llenar_matriz(o: &Obj, m: Matriz) -> Hecho {
    match o {
        Obj::Lista(a, _) if a.largo == 6 => {
            for (i, v) in [m.a, m.b, m.c, m.d, m.e, m.f].into_iter().enumerate() {
                a.poner(i, Obj::Real(v));
            }
            Ok(())
        }
        _ => Err(Fallo::Error("typecheck")),
    }
}

impl Interprete<'_> {
    pub(super) fn guardar_graficos(&mut self) -> usize {
        if self.gpila.len() < ESTADOS {
            self.gpila.push(self.g.clone());
        }
        self.gpila.len()
    }

    pub(super) fn restaurar_graficos(&mut self, marca: usize) {
        if marca >= 1 && marca <= self.gpila.len() {
            self.gpila.truncate(marca);
            if let Some(g) = self.gpila.pop() {
                self.g = g;
            }
        }
    }

    /// El color de unas componentes en un espacio.
    pub(super) fn color_de(&mut self, espacio: &Espacio, c: &[f64]) -> Result<[u8; 3], Fallo> {
        let v = |i: usize| c.get(i).copied().unwrap_or(0.0);
        Ok(match espacio {
            Espacio::Gris => color::de_gris(v(0)),
            Espacio::Rgb => color::de_rgb(v(0), v(1), v(2)),
            Espacio::Cmyk => color::de_cmyk(v(0), v(1), v(2), v(3)),
            Espacio::Patron => [128, 128, 128],
            Espacio::Indexado { base, maximo, tabla } => {
                let i = (v(0).max(0.0) as usize).min(*maximo);
                let k = base.componentes();
                let tabla = tabla.copia();
                let comps: Vec<f64> = (0..k).map(|j| f64::from(tabla.get(i * k + j).copied().unwrap_or(0)) / 255.0).collect();
                let base = base.clone();
                self.color_de(&base, &comps)?
            }
            Espacio::Tinta { alterno, tinte, .. } => {
                let base = self.pila.len();
                for &x in c {
                    self.meter(Obj::Real(x))?;
                }
                self.llamar(tinte.clone())?;
                let mut salida: Vec<f64> =
                    self.pila.split_off(base.min(self.pila.len())).iter().filter_map(Obj::numero).collect();
                salida.truncate(8);
                let alterno = alterno.clone();
                self.color_de(&alterno, &salida)?
            }
        })
    }

    fn poner_color(&mut self, espacio: Espacio, comps: Vec<f64>) -> Hecho {
        self.g.rgb = self.color_de(&espacio, &comps)?;
        self.g.espacio = espacio;
        self.g.componentes = comps;
        Ok(())
    }

    pub(super) fn espacio_de(&mut self, o: &Obj, hondura: u32) -> Result<Espacio, Fallo> {
        if hondura > 6 {
            return Err(Fallo::Error("limitcheck"));
        }
        let (familia, lista) = match o {
            Obj::Nombre(n, _) => (n.clone(), None),
            Obj::Lista(a, _) => match a.en(0) {
                Some(Obj::Nombre(n, _)) => (n, Some(a.clone())),
                _ => return Err(Fallo::Error("typecheck")),
            },
            _ => return Err(Fallo::Error("typecheck")),
        };
        let parte = |i: usize| lista.as_ref().and_then(|a| a.en(i)).ok_or(Fallo::Error("rangecheck"));
        Ok(match &*familia {
            "DeviceGray" | "CIEBasedA" => Espacio::Gris,
            "DeviceRGB" | "CIEBasedABC" | "CIEBasedDEF" => Espacio::Rgb,
            "DeviceCMYK" | "CIEBasedDEFG" => Espacio::Cmyk,
            "ICCBased" => {
                let n = match parte(1)? {
                    Obj::Dicc(d) => d.borrow().mapa.get(&Clave::Nombre("N".into())).and_then(Obj::numero),
                    _ => None,
                };
                match n.map(|n| n as i64) {
                    Some(1) => Espacio::Gris,
                    Some(4) => Espacio::Cmyk,
                    _ => Espacio::Rgb,
                }
            }
            "Indexed" => {
                let base = self.espacio_de(&parte(1)?, hondura + 1)?;
                let maximo = (parte(2)?.numero().unwrap_or(0.0) as usize).min(4095);
                let tabla = match parte(3)? {
                    Obj::Cadena(c, _) => c,
                    proc => {
                        // Un procedimiento da las componentes de cada índice.
                        let k = base.componentes();
                        let mut v = Vec::new();
                        for i in 0..=maximo.min(255) {
                            let base_pila = self.pila.len();
                            self.meter(Obj::Entero(i as i64))?;
                            self.llamar(proc.clone())?;
                            let salida = self.pila.split_off(base_pila.min(self.pila.len()));
                            for j in 0..k {
                                v.push(crate::numeros::a_byte(salida.get(j).and_then(Obj::numero).unwrap_or(0.0)));
                            }
                        }
                        Cad::nueva(v)
                    }
                };
                Espacio::Indexado { base: Box::new(base), maximo, tabla }
            }
            "Separation" | "DeviceN" => {
                let n = match parte(1)? {
                    Obj::Lista(a, _) => a.largo,
                    _ => 1,
                };
                if n == 0 || n > 8 {
                    return Err(Fallo::Error("limitcheck"));
                }
                let alterno = self.espacio_de(&parte(2)?, hondura + 1)?;
                let tinte = parte(3)?;
                Espacio::Tinta { n, alterno: Box::new(alterno), tinte }
            }
            "Pattern" => Espacio::Patron,
            _ => return Err(Fallo::Error("undefined")),
        })
    }

    fn mover_a(&mut self, x: f64, y: f64, relativo: bool) -> Result<(f64, f64), Fallo> {
        if relativo {
            let (cx, cy) = self.g.camino.actual.ok_or(Fallo::Error("nocurrentpoint"))?;
            let (dx, dy) = self.g.ctm.aplicar_vector(x, y);
            Ok((cx + dx, cy + dy))
        } else {
            Ok(self.g.ctm.aplicar(x, y))
        }
    }

    fn curva_a(&mut self, v: [f64; 6], relativo: bool) -> Hecho {
        let a = self.mover_a(v[0], v[1], relativo)?;
        let b = self.mover_a(v[2], v[3], relativo)?;
        let c = self.mover_a(v[4], v[5], relativo)?;
        if self.g.camino.actual.is_none() {
            return Err(Fallo::Error("nocurrentpoint"));
        }
        self.g.camino.curva(a.0, a.1, b.0, b.1, c.0, c.1);
        Ok(())
    }

    /// Un arco en coordenadas del usuario, de `a` a `b` grados.
    fn arco(&mut self, x: f64, y: f64, r: f64, a: f64, b: f64) -> Hecho {
        let inversa = self.g.ctm.inversa().ok_or(Fallo::Error("undefinedresult"))?;
        let mut trozo = Camino::default();
        let seguir = self.g.camino.actual.is_some();
        if let Some((px, py)) = self.g.camino.actual {
            let (px, py) = inversa.aplicar(px, py);
            trozo.mover(px, py);
        }
        trozo.arco(x, y, r, a * PI / 180.0, b * PI / 180.0);
        anexar(&mut self.g.camino, &trozo.transformado(&self.g.ctm), seguir);
        Ok(())
    }

    /// `arct`: el arco tangente a las rectas (actual→p1) y (p1→p2).
    fn arco_tangente(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Result<[f64; 4], Fallo> {
        let (x0, y0) = self.g.punto()?;
        let unidad = |dx: f64, dy: f64| {
            let l = raiz(dx * dx + dy * dy);
            (l > 1e-9).then(|| (dx / l, dy / l))
        };
        let (Some(a), Some(b)) = (unidad(x0 - x1, y0 - y1), unidad(x2 - x1, y2 - y1)) else {
            let (x, y) = self.g.ctm.aplicar(x1, y1);
            self.g.camino.linea(x, y);
            return Ok([x1, y1, x1, y1]);
        };
        let cruz = a.0 * b.1 - a.1 * b.0;
        let punto = a.0 * b.0 + a.1 * b.1;
        if absoluto(cruz) < 1e-9 {
            let (x, y) = self.g.ctm.aplicar(x1, y1);
            self.g.camino.linea(x, y);
            return Ok([x1, y1, x1, y1]);
        }
        // Distancia del vértice a los puntos de tangencia.
        let d = r * (1.0 + punto) / absoluto(cruz);
        let t1 = (x1 + a.0 * d, y1 + a.1 * d);
        let t2 = (x1 + b.0 * d, y1 + b.1 * d);
        let signo = if cruz > 0.0 { 1.0 } else { -1.0 };
        let centro = (t1.0 - a.1 * r * signo, t1.1 + a.0 * r * signo);
        let angulo = |p: (f64, f64)| arcotangente2(p.1 - centro.1, p.0 - centro.0) * 180.0 / PI;
        let (ini, mut fin) = (angulo(t1), angulo(t2));
        // Siempre por el arco corto.
        while fin - ini > 180.0 {
            fin -= 360.0;
        }
        while fin - ini < -180.0 {
            fin += 360.0;
        }
        self.arco(centro.0, centro.1, r, ini, fin)?;
        Ok([t1.0, t1.1, t2.0, t2.1])
    }

    pub(super) fn rellenar_camino(&mut self, camino: &Camino, regla: Regla) {
        let p = camino.poligonos(&Matriz::IDENTIDAD);
        if matches!(self.g.espacio, Espacio::Patron) {
            self.avisar("los patrones de PostScript van como gris");
        }
        self.destino.lienzo.rellenar(&p, regla, self.g.tinta(), &self.g.recorte);
        self.pintada = true;
    }

    pub(super) fn trazar_camino(&mut self, camino: &Camino) {
        let Some(inversa) = self.g.ctm.inversa() else { return };
        let p = trazar(&camino.transformado(&inversa), &self.g.ctm, &self.g.pluma);
        self.destino.lienzo.rellenar(&p, Regla::Enrollado, self.g.tinta(), &self.g.recorte);
        self.pintada = true;
    }

    fn cortar_camino(&mut self, camino: &Camino, regla: Regla) {
        let p = camino.poligonos(&Matriz::IDENTIDAD);
        self.g.recorte = self.destino.lienzo.cortar(&p, regla, &self.g.recorte);
    }

    /// Los rectángulos de `rectfill` y compañía: cuatro números o una lista.
    fn rectangulos(&mut self) -> Result<Camino, Fallo> {
        let v = match self.sacar()? {
            o @ Obj::Lista(..) => Self::numeros_de(&o)?,
            o => {
                let h = o.numero().ok_or(Fallo::Error("typecheck"))?;
                let [x, y, w] = self.numeros()?;
                alloc::vec![x, y, w, h]
            }
        };
        let mut c = Camino::default();
        for r in v.chunks_exact(4) {
            c.rectangulo(r[0], r[1], r[2], r[3]);
        }
        Ok(c.transformado(&self.g.ctm))
    }

    /// Una matriz opcional arriba de la pila (la forma de `translate`, `scale`…).
    fn matriz_opcional(&mut self) -> Option<Obj> {
        match self.pila.last() {
            Some(Obj::Lista(a, _)) if a.largo == 6 => self.pila.pop(),
            _ => None,
        }
    }

    fn con_matriz(&mut self, destino: Option<Obj>, m: Matriz) -> Hecho {
        match destino {
            Some(o) => {
                llenar_matriz(&o, m)?;
                self.meter(o)
            }
            None => {
                self.g.ctm = m.luego(&self.g.ctm);
                Ok(())
            }
        }
    }

    fn transformar(&mut self, inversa: bool, vector: bool) -> Hecho {
        let m = match self.matriz_opcional() {
            Some(o) => matriz_de(&o)?,
            None => self.g.ctm,
        };
        let m = if inversa { m.inversa().ok_or(Fallo::Error("undefinedresult"))? } else { m };
        let [x, y] = self.numeros()?;
        let (x, y) = if vector { m.aplicar_vector(x, y) } else { m.aplicar(x, y) };
        self.meter(Obj::Real(x))?;
        self.meter(Obj::Real(y))
    }

    fn lista_de(&mut self, v: &[f64]) -> Result<Obj, Fallo> {
        let a = self.lista(v.iter().map(|&x| Obj::Real(x)).collect())?;
        Ok(Obj::Lista(a, false))
    }

    fn para_cada_tramo(&mut self) -> Hecho {
        let cerrar = self.procedimiento()?;
        let curva = self.procedimiento()?;
        let linea = self.procedimiento()?;
        let mover = self.procedimiento()?;
        let inversa = self.g.ctm.inversa().ok_or(Fallo::Error("undefinedresult"))?;
        let tramos = self.g.camino.transformado(&inversa).tramos().to_vec();
        for t in tramos.into_iter().take(100_000) {
            let (v, proc): (Vec<f64>, &Obj) = match t {
                Tramo::Mover(x, y) => (alloc::vec![x, y], &mover),
                Tramo::Linea(x, y) => (alloc::vec![x, y], &linea),
                Tramo::Curva(a, b, c, d, e, f) => (alloc::vec![a, b, c, d, e, f], &curva),
                Tramo::Cerrar => (Vec::new(), &cerrar),
            };
            for x in v {
                self.meter(Obj::Real(x))?;
            }
            self.llamar(proc.clone())?;
        }
        Ok(())
    }

    pub(super) fn grafico(&mut self, n: &'static str) -> Option<Hecho> {
        Some(match n {
            "gsave" => {
                self.guardar_graficos();
                Ok(())
            }
            "grestore" => {
                if let Some(g) = self.gpila.pop() {
                    self.g = g;
                }
                Ok(())
            }
            "grestoreall" => {
                if !self.gpila.is_empty() {
                    self.gpila.truncate(1);
                    if let Some(g) = self.gpila.pop() {
                        self.g = g;
                    }
                }
                Ok(())
            }
            "initgraphics" => {
                let (m, todo) = (self.g.inicial, self.g.recorte_inicial.clone());
                self.g.reiniciar(m, todo);
                Ok(())
            }
            "setlinewidth" => self.numero().map(|w| self.g.pluma.grosor = absoluto(w)),
            "currentlinewidth" => self.meter(Obj::Real(self.g.pluma.grosor)),
            "setlinecap" => self.entero().map(|v| {
                self.g.pluma.extremo = match v {
                    1 => Extremo::Redondo,
                    2 => Extremo::Cuadrado,
                    _ => Extremo::Romo,
                }
            }),
            "setlinejoin" => self.entero().map(|v| {
                self.g.pluma.union = match v {
                    1 => Union::Redonda,
                    2 => Union::Bisel,
                    _ => Union::Inglete,
                }
            }),
            "currentlinecap" => self.meter(Obj::Entero(match self.g.pluma.extremo {
                Extremo::Romo => 0,
                Extremo::Redondo => 1,
                Extremo::Cuadrado => 2,
            })),
            "currentlinejoin" => self.meter(Obj::Entero(match self.g.pluma.union {
                Union::Inglete => 0,
                Union::Redonda => 1,
                Union::Bisel => 2,
            })),
            "setmiterlimit" => self.numero().map(|v| self.g.pluma.limite_inglete = v.max(1.0)),
            "currentmiterlimit" => self.meter(Obj::Real(self.g.pluma.limite_inglete)),
            "setdash" => self.numero().and_then(|fase| {
                let mut v = Self::numeros_de(&self.sacar()?)?;
                v.truncate(32);
                self.g.pluma.guiones = v;
                self.g.pluma.fase = fase;
                Ok(())
            }),
            "currentdash" => {
                let v = self.g.pluma.guiones.clone();
                let fase = self.g.pluma.fase;
                self.lista_de(&v).and_then(|a| {
                    self.meter(a)?;
                    self.meter(Obj::Real(fase))
                })
            }
            "setflat" => self.numero().map(|v| self.g.plano = v),
            "currentflat" => self.meter(Obj::Real(self.g.plano)),
            "setstrokeadjust" | "setoverprint" | "settransfer" | "setcolorrendering" | "setsmoothness"
            | "setrenderingintent" | "sethalftone" | "setblackgeneration" | "setundercolorremoval" => {
                self.sacar().map(drop)
            }
            "currentstrokeadjust" | "currentoverprint" => self.meter(Obj::Logico(false)),
            "setcolortransfer" | "setcolorscreen" => {
                let k = if n == "setcolortransfer" { 4 } else { 12 };
                (0..k).try_for_each(|_| self.sacar().map(drop))
            }
            "setscreen" => (0..3).try_for_each(|_| self.sacar().map(drop)),
            "currenttransfer" | "currentblackgeneration" | "currentundercolorremoval" | "currenthalftone" => {
                self.lista(Vec::new()).and_then(|a| self.meter(Obj::Lista(a, true)))
            }
            "currentcolortransfer" => (0..4).try_for_each(|_| -> Hecho {
                let a = self.lista(Vec::new())?;
                self.meter(Obj::Lista(a, true))
            }),
            "currentscreen" | "currentcolorscreen" => {
                let k = if n == "currentscreen" { 1 } else { 4 };
                (0..k).try_for_each(|_| -> Hecho {
                    self.meter(Obj::Real(60.0))?;
                    self.meter(Obj::Real(45.0))?;
                    let a = self.lista(Vec::new())?;
                    self.meter(Obj::Lista(a, true))
                })
            }
            "setgray" => self.numero().and_then(|g| self.poner_color(Espacio::Gris, alloc::vec![g])),
            "setrgbcolor" => self.numeros::<3>().and_then(|v| self.poner_color(Espacio::Rgb, v.to_vec())),
            "setcmykcolor" => self.numeros::<4>().and_then(|v| self.poner_color(Espacio::Cmyk, v.to_vec())),
            "sethsbcolor" => self.numeros::<3>().and_then(|[h, s, v]| {
                let c = color::de_hsb(h, s, v);
                let v = c.map(|x| f64::from(x) / 255.0);
                self.poner_color(Espacio::Rgb, v.to_vec())
            }),
            "currentgray" => self.meter(Obj::Real(f64::from(gris_de(self.g.rgb)) / 255.0)),
            "currentrgbcolor" => {
                let c = self.g.rgb.map(|x| f64::from(x) / 255.0);
                c.into_iter().try_for_each(|x| self.meter(Obj::Real(x)))
            }
            "currentcmykcolor" => {
                let [r, g, b] = self.g.rgb.map(|x| f64::from(x) / 255.0);
                let k = 1.0 - r.max(g).max(b);
                [1.0 - r - k, 1.0 - g - k, 1.0 - b - k, k].into_iter().try_for_each(|x| self.meter(Obj::Real(x)))
            }
            "currenthsbcolor" => {
                let [r, g, b] = self.g.rgb.map(|x| f64::from(x) / 255.0);
                let (mayor, menor) = (r.max(g).max(b), r.min(g).min(b));
                let d = mayor - menor;
                let h = if d == 0.0 {
                    0.0
                } else if mayor == r {
                    let h = (g - b) / d;
                    if h < 0.0 { h + 6.0 } else { h }
                } else if mayor == g {
                    (b - r) / d + 2.0
                } else {
                    (r - g) / d + 4.0
                };
                let s = if mayor == 0.0 { 0.0 } else { d / mayor };
                [h / 6.0, s, mayor].into_iter().try_for_each(|x| self.meter(Obj::Real(x)))
            }
            "setcolorspace" => self.sacar().and_then(|o| {
                let e = self.espacio_de(&o, 0)?;
                let comps = match &e {
                    Espacio::Cmyk => alloc::vec![0.0, 0.0, 0.0, 1.0],
                    Espacio::Tinta { n, .. } => alloc::vec![1.0; *n],
                    e => alloc::vec![0.0; e.componentes()],
                };
                self.poner_color(e, comps)
            }),
            "currentcolorspace" => {
                let nombre = match self.g.espacio {
                    Espacio::Rgb => "DeviceRGB",
                    Espacio::Cmyk => "DeviceCMYK",
                    Espacio::Patron => "Pattern",
                    _ => "DeviceGray",
                };
                self.lista(alloc::vec![Obj::nombre(nombre, false)]).and_then(|a| self.meter(Obj::Lista(a, false)))
            }
            "setcolor" => {
                let e = self.g.espacio.clone();
                if matches!(e, Espacio::Patron) {
                    self.avisar("los patrones de PostScript van como gris");
                    self.sacar().map(drop)
                } else {
                    let mut comps = alloc::vec![0.0; e.componentes()];
                    let r = comps.iter_mut().rev().try_for_each(|h| -> Hecho {
                        *h = self.numero()?;
                        Ok(())
                    });
                    r.and_then(|()| self.poner_color(e, comps))
                }
            }
            "currentcolor" => {
                let c = self.g.componentes.clone();
                c.into_iter().try_for_each(|x| self.meter(Obj::Real(x)))
            }
            "setpattern" => {
                self.avisar("los patrones de PostScript van como gris");
                self.g.espacio = Espacio::Patron;
                self.g.rgb = [128, 128, 128];
                self.sacar().map(drop)
            }
            "makepattern" => self.sacar().map(drop),
            "matrix" => self.lista_de(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).and_then(|a| self.meter(a)),
            "identmatrix" => self.sacar().and_then(|o| {
                llenar_matriz(&o, Matriz::IDENTIDAD)?;
                self.meter(o)
            }),
            "currentmatrix" => self.sacar().and_then(|o| {
                llenar_matriz(&o, self.g.ctm)?;
                self.meter(o)
            }),
            "defaultmatrix" => self.sacar().and_then(|o| {
                llenar_matriz(&o, self.g.inicial)?;
                self.meter(o)
            }),
            "setmatrix" => self.sacar().and_then(|o| {
                self.g.ctm = matriz_de(&o)?;
                Ok(())
            }),
            "initmatrix" => {
                self.g.ctm = self.g.inicial;
                Ok(())
            }
            "concat" => self.sacar().and_then(|o| {
                let m = matriz_de(&o)?;
                self.g.ctm = m.luego(&self.g.ctm);
                Ok(())
            }),
            "translate" => {
                let d = self.matriz_opcional();
                self.numeros::<2>().and_then(|[x, y]| self.con_matriz(d, Matriz::traslacion(x, y)))
            }
            "scale" => {
                let d = self.matriz_opcional();
                self.numeros::<2>().and_then(|[x, y]| self.con_matriz(d, Matriz::escala(x, y)))
            }
            "rotate" => {
                let d = self.matriz_opcional();
                self.numero().and_then(|a| {
                    let a = a * PI / 180.0;
                    let (s, c) = (seno(a), coseno(a));
                    self.con_matriz(d, Matriz::nueva(c, s, -s, c, 0.0, 0.0))
                })
            }
            "transform" => self.transformar(false, false),
            "itransform" => self.transformar(true, false),
            "dtransform" => self.transformar(false, true),
            "idtransform" => self.transformar(true, true),
            "concatmatrix" => self.sacar().and_then(|d| {
                let b = matriz_de(&self.sacar()?)?;
                let a = matriz_de(&self.sacar()?)?;
                llenar_matriz(&d, a.luego(&b))?;
                self.meter(d)
            }),
            "invertmatrix" => self.sacar().and_then(|d| {
                let a = matriz_de(&self.sacar()?)?;
                llenar_matriz(&d, a.inversa().ok_or(Fallo::Error("undefinedresult"))?)?;
                self.meter(d)
            }),
            "newpath" => {
                self.g.camino.limpiar();
                Ok(())
            }
            "currentpoint" => self.g.punto().and_then(|(x, y)| {
                self.meter(Obj::Real(x))?;
                self.meter(Obj::Real(y))
            }),
            "moveto" | "rmoveto" | "lineto" | "rlineto" => self.numeros::<2>().and_then(|[x, y]| {
                let (x, y) = self.mover_a(x, y, n.starts_with('r'))?;
                if n.ends_with("moveto") {
                    self.g.camino.mover(x, y);
                } else {
                    if self.g.camino.actual.is_none() {
                        return Err(Fallo::Error("nocurrentpoint"));
                    }
                    self.g.camino.linea(x, y);
                }
                Ok(())
            }),
            "curveto" => self.numeros::<6>().and_then(|v| self.curva_a(v, false)),
            "rcurveto" => self.numeros::<6>().and_then(|v| self.curva_a(v, true)),
            "closepath" => {
                self.g.camino.cerrar();
                Ok(())
            }
            "arc" | "arcn" => self.numeros::<5>().and_then(|[x, y, r, a, mut b]| {
                if n == "arc" {
                    while b < a && a - b < 360_000.0 {
                        b += 360.0;
                    }
                } else {
                    while b > a && b - a < 360_000.0 {
                        b -= 360.0;
                    }
                }
                self.arco(x, y, r, a, b)
            }),
            "arct" | "arcto" => self.numeros::<5>().and_then(|[x1, y1, x2, y2, r]| {
                let t = self.arco_tangente(x1, y1, x2, y2, r)?;
                if n == "arcto" {
                    for v in t {
                        self.meter(Obj::Real(v))?;
                    }
                }
                Ok(())
            }),
            "flattenpath" | "reversepath" => Ok(()),
            "setbbox" => self.numeros::<4>().map(drop),
            "rectappend" => self.rectangulos().map(|c| anexar(&mut self.g.camino, &c, false)),
            "strokepath" => {
                if let Some(inversa) = self.g.ctm.inversa() {
                    let p = trazar(&self.g.camino.transformado(&inversa), &self.g.ctm, &self.g.pluma);
                    self.g.camino.limpiar();
                    for q in p.lista() {
                        for (k, &(x, y)) in q.iter().enumerate() {
                            let (x, y) = (f64::from(x) / 256.0, f64::from(y) / 256.0);
                            if k == 0 { self.g.camino.mover(x, y) } else { self.g.camino.linea(x, y) }
                        }
                        self.g.camino.cerrar();
                    }
                }
                Ok(())
            }
            "clippath" => {
                let r = &self.g.recorte;
                let (x0, y0, x1, y1) = (r.x0 as f64, r.y0 as f64, r.x1 as f64, r.y1 as f64);
                self.g.camino.limpiar();
                self.g.camino.rectangulo(x0, y0, x1 - x0, y1 - y0);
                Ok(())
            }
            "pathbbox" => self.g.ctm.inversa().ok_or(Fallo::Error("undefinedresult")).and_then(|inversa| {
                let (mut a, mut b, mut c, mut d) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for t in self.g.camino.transformado(&inversa).tramos() {
                    let puntos = match *t {
                        Tramo::Mover(x, y) | Tramo::Linea(x, y) => [(x, y); 3],
                        Tramo::Curva(x1, y1, x2, y2, x3, y3) => [(x1, y1), (x2, y2), (x3, y3)],
                        Tramo::Cerrar => continue,
                    };
                    for (x, y) in puntos {
                        (a, b, c, d) = (a.min(x), b.min(y), c.max(x), d.max(y));
                    }
                }
                if a > c {
                    return Err(Fallo::Error("nocurrentpoint"));
                }
                [a, b, c, d].into_iter().try_for_each(|v| self.meter(Obj::Real(v)))
            }),
            "pathforall" => self.para_cada_tramo(),
            "fill" | "eofill" => {
                let c = core::mem::take(&mut self.g.camino);
                self.rellenar_camino(&c, if n == "fill" { Regla::Enrollado } else { Regla::ParImpar });
                Ok(())
            }
            "stroke" => {
                let c = core::mem::take(&mut self.g.camino);
                self.trazar_camino(&c);
                Ok(())
            }
            "rectfill" => self.rectangulos().map(|c| self.rellenar_camino(&c, Regla::Enrollado)),
            "rectstroke" => {
                // Puede traer además una matriz (seis números no son rectángulos).
                let matriz = self.matriz_opcional();
                self.rectangulos().and_then(|c| {
                    let antes = self.g.ctm;
                    if let Some(m) = matriz {
                        self.g.ctm = matriz_de(&m)?.luego(&antes);
                    }
                    self.trazar_camino(&c);
                    self.g.ctm = antes;
                    Ok(())
                })
            }
            "rectclip" => self.rectangulos().map(|c| {
                self.cortar_camino(&c, Regla::Enrollado);
                self.g.camino.limpiar();
            }),
            "clip" | "eoclip" => {
                let c = self.g.camino.clone();
                self.cortar_camino(&c, if n == "clip" { Regla::Enrollado } else { Regla::ParImpar });
                Ok(())
            }
            "initclip" => {
                self.g.recorte = self.g.recorte_inicial.clone();
                Ok(())
            }
            "clipsave" => {
                if self.g.pila_de_recortes.len() < 64 {
                    self.g.pila_de_recortes.push(self.g.recorte.clone());
                }
                Ok(())
            }
            "cliprestore" => {
                if let Some(r) = self.g.pila_de_recortes.pop() {
                    self.g.recorte = r;
                }
                Ok(())
            }
            "erasepage" => {
                self.destino.lienzo.blanquear();
                Ok(())
            }
            "showpage" => self.entregar().map(|()| self.empezar_hoja()),
            "copypage" => self.entregar(),
            "shfill" => {
                self.avisar(String::from("los sombreados de PostScript no se dibujan"));
                self.sacar().map(drop)
            }
            "nulldevice" => {
                // Un recorte vacío: no se pinta nada más.
                let nada = Camino::default();
                self.cortar_camino(&nada, Regla::Enrollado);
                Ok(())
            }
            _ => return None,
        })
    }
}
