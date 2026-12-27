//! El intérprete de los flujos de contenido (§7.8 y §8): caminos, recorte,
//! colores, patrones, texto, formularios, imágenes y estado gráfico. Lo que no se
//! sabe hacer se anota en los avisos.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use super::colores::{self, Espacio};
use super::documento::{Datos, Documento, Pagina};
use super::letras::{Letra, Programa};
use super::objetos::{Dicc, Lexico, Objeto, es_blanco};
use super::{imagenes, sombreados};
use crate::camino::{Camino, Extremo, Matriz, Pluma, Poligonos, Union, trazar};
use crate::imagen::Imagen;
use crate::lienzo::{Lienzo, Mezcla, Recorte, Regla, Tinta};
use crate::numeros::{a_byte, piso, techo};

/// Los operadores que se ejecutan por página como mucho.
const PASOS: usize = 8_000_000;
/// Lo más anidado: formularios, patrones y glifos.
const HONDURA: u32 = 12;
/// Las repeticiones de un patrón.
const TESELAS: f64 = 4000.0;

#[derive(Clone)]
struct Color {
    espacio: Rc<Espacio>,
    rgb: [u8; 3],
    componentes: Vec<f64>,
    patron: Option<Rc<str>>,
}

impl Color {
    fn de(espacio: Espacio) -> Color {
        let componentes = espacio.inicial();
        let rgb = espacio.a_rgb(&componentes);
        Color { espacio: Rc::new(espacio), rgb, componentes, patron: None }
    }
}

#[derive(Clone)]
struct Estado {
    ctm: Matriz,
    /// Las coordenadas del flujo en que se está: las de sus patrones.
    base: Matriz,
    relleno: Color,
    linea: Color,
    alfa: u8,
    alfa_linea: u8,
    mezcla: Mezcla,
    pluma: Pluma,
    recorte: Recorte,
    /// El recorte sin la máscara suave, cuando hay una.
    sin_mascara: Option<Recorte>,
    /// Los glifos de Type 3 sin color propio y los patrones sin color.
    color_fijo: bool,
    entre_letras: f64,
    entre_palabras: f64,
    escala_h: f64,
    interlinea: f64,
    letra: Option<Rc<Letra>>,
    cuerpo: f64,
    modo: i64,
    elevacion: f64,
}

pub struct Dibujante<'a> {
    doc: &'a Documento,
    lienzo: &'a mut Lienzo,
    pub avisos: BTreeSet<String>,
    letras: &'a mut BTreeMap<u32, Rc<Letra>>,
    imagenes: BTreeMap<u32, Rc<Imagen>>,
    bytes_de_imagenes: usize,
    /// Los grupos de contenido opcional apagados.
    apagados: BTreeSet<u32>,
    pasos: usize,
}

fn tinta(c: &Color, alfa: u8, mezcla: Mezcla) -> Tinta {
    Tinta { color: c.rgb, opacidad: if matches!(*c.espacio, Espacio::Nada) { 0 } else { alfa }, mezcla }
}

fn ultimos<const N: usize>(ops: &[Objeto]) -> [f64; N] {
    let mut v = [0.0; N];
    let desde = ops.len().saturating_sub(N);
    for (h, o) in v.iter_mut().zip(&ops[desde..]) {
        *h = o.numero().unwrap_or(0.0);
    }
    v
}

fn matriz_de(v: &[f64]) -> Option<Matriz> {
    match v {
        &[a, b, c, d, e, f] => Some(Matriz::nueva(a, b, c, d, e, f)),
        _ => None,
    }
}

fn caja(x0: f64, y0: f64, x1: f64, y1: f64, m: &Matriz) -> Poligonos {
    let mut c = Camino::default();
    c.rectangulo(x0, y0, x1 - x0, y1 - y0);
    c.poligonos(m)
}

impl<'a> Dibujante<'a> {
    pub fn nuevo(doc: &'a Documento, lienzo: &'a mut Lienzo, letras: &'a mut BTreeMap<u32, Rc<Letra>>) -> Dibujante<'a> {
        let propiedades = doc.de(&doc.catalogo(), "OCProperties");
        let apagados = propiedades
            .dicc()
            .map(|p| doc.de(p, "D"))
            .and_then(|d| d.dicc().map(|d| doc.de(d, "OFF")))
            .and_then(|l| l.lista().map(|l| l.iter().filter_map(|o| match o {
                Objeto::Ref(n, _) => Some(*n),
                _ => None,
            }).collect()))
            .unwrap_or_default();
        Dibujante {
            doc,
            lienzo,
            avisos: BTreeSet::new(),
            letras,
            imagenes: BTreeMap::new(),
            bytes_de_imagenes: 0,
            apagados,
            pasos: 0,
        }
    }

    fn avisar(&mut self, aviso: impl Into<String>) {
        if self.avisos.len() < 32 {
            self.avisos.insert(aviso.into());
        }
    }

    fn inicial(&self, m: Matriz) -> Estado {
        Estado {
            ctm: m,
            base: m,
            relleno: Color::de(Espacio::Gris),
            linea: Color::de(Espacio::Gris),
            alfa: 255,
            alfa_linea: 255,
            mezcla: Mezcla::Normal,
            pluma: Pluma::default(),
            recorte: self.lienzo.todo(),
            sin_mascara: None,
            color_fijo: false,
            entre_letras: 0.0,
            entre_palabras: 0.0,
            escala_h: 1.0,
            interlinea: 0.0,
            letra: None,
            cuerpo: 1.0,
            modo: 0,
            elevacion: 0.0,
        }
    }

    /// Dibuja la página; `m` lleva sus puntos (y hacia arriba) a la hoja.
    pub fn pagina(&mut self, pagina: &Pagina, m: Matriz) {
        let mut estado = self.inicial(m);
        let [x0, y0, x1, y1] = pagina.caja;
        estado.recorte = self.lienzo.cortar(&caja(x0, y0, x1, y1, &m), Regla::Enrollado, &estado.recorte);
        // Los flujos de una página son uno solo.
        let contenidos = self.doc.de(&pagina.dicc, "Contents");
        let partes: Vec<Objeto> = match contenidos.lista() {
            Some(l) => l.iter().take(1000).cloned().collect(),
            None => alloc::vec![contenidos.clone()],
        };
        let mut todo = Vec::new();
        for p in &partes {
            match self.doc.contenido(p) {
                Ok(d) => {
                    if todo.len() + d.len() > 256 << 20 || todo.try_reserve(d.len() + 1).is_err() {
                        self.avisar("el contenido de una página es demasiado grande y va cortado");
                        break;
                    }
                    todo.extend_from_slice(&d);
                    todo.push(b'\n');
                }
                Err(e) => self.avisar(e),
            }
        }
        self.ejecutar(&todo, &pagina.recursos, estado.clone(), 0);
        self.anotaciones(pagina, &estado);
    }

    /// Las anotaciones que se imprimen (§12.5): lo rellenado en los formularios.
    fn anotaciones(&mut self, pagina: &Pagina, estado: &Estado) {
        let lista = self.doc.de(&pagina.dicc, "Annots");
        for a in lista.lista().unwrap_or(&[]).iter().take(5000) {
            let Objeto::Dicc(a) = self.doc.resolver(a) else { continue };
            let banderas = self.doc.de(&a, "F").entero().unwrap_or(0);
            // Con «imprimir» y sin «oculta».
            if banderas & 4 == 0 || banderas & 2 != 0 {
                continue;
            }
            let ap = self.doc.de(&a, "AP");
            let Some(ap) = ap.dicc() else { continue };
            let mut n = self.doc.de(ap, "N");
            if let Objeto::Dicc(estados) = &n {
                let cual = self.doc.de(&a, "AS");
                n = self.doc.de(estados, cual.nombre().unwrap_or("Off"));
            }
            let Objeto::Flujo(f) = n else { continue };
            let r = self.doc.numeros(&self.doc.de(&a, "Rect"));
            let b = self.doc.numeros(&self.doc.de(&f.dicc, "BBox"));
            let (&[rx0, ry0, rx1, ry1], &[bx0, by0, bx1, by1]) = (&r[..], &b[..]) else { continue };
            let propia = matriz_de(&self.doc.numeros(&self.doc.de(&f.dicc, "Matrix"))).unwrap_or(Matriz::IDENTIDAD);
            // La caja transformada se lleva al rectángulo (§12.5.5).
            let esquinas =
                [propia.aplicar(bx0, by0), propia.aplicar(bx1, by0), propia.aplicar(bx0, by1), propia.aplicar(bx1, by1)];
            let (mut ax0, mut ay0, mut ax1, mut ay1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for (x, y) in esquinas {
                (ax0, ay0, ax1, ay1) = (ax0.min(x), ay0.min(y), ax1.max(x), ay1.max(y));
            }
            if !(ax1 > ax0 && ay1 > ay0) {
                continue;
            }
            let (sx, sy) = ((rx1 - rx0) / (ax1 - ax0), (ry1 - ry0) / (ay1 - ay0));
            let ajuste = Matriz::nueva(sx, 0.0, 0.0, sy, rx0 - ax0 * sx, ry0 - ay0 * sy);
            let mut e = estado.clone();
            e.ctm = ajuste.luego(&estado.ctm);
            self.formulario(&f, &pagina.recursos, e, 1);
        }
    }

    fn formulario(&mut self, f: &super::objetos::Flujo, recursos: &Rc<Dicc>, mut estado: Estado, hondura: u32) {
        if hondura >= HONDURA {
            self.avisar("formularios anidados de más: algo no se dibuja");
            return;
        }
        if let Some(m) = matriz_de(&self.doc.numeros(&self.doc.de(&f.dicc, "Matrix"))) {
            estado.ctm = m.luego(&estado.ctm);
        }
        estado.base = estado.ctm;
        if let &[a, b, c, d] = &self.doc.numeros(&self.doc.de(&f.dicc, "BBox"))[..] {
            estado.recorte = self.lienzo.cortar(&caja(a, b, c, d, &estado.ctm), Regla::Enrollado, &estado.recorte);
        }
        let propios = match self.doc.de(&f.dicc, "Resources") {
            Objeto::Dicc(r) => r,
            _ => recursos.clone(),
        };
        match self.doc.datos(f) {
            Ok(Datos { bytes, imagen: None }) => self.ejecutar(&bytes, &propios, estado, hondura),
            Ok(_) => self.avisar("un formulario con un filtro que no se sabe abrir"),
            Err(e) => self.avisar(e),
        }
    }

    fn recurso(&self, recursos: &Dicc, clase: &str, nombre: &str) -> Option<Objeto> {
        let c = self.doc.de(recursos, clase);
        c.dicc().and_then(|d| d.obtener(nombre)).cloned()
    }

    fn escondido(&self, o: &Objeto) -> bool {
        match o {
            Objeto::Ref(n, _) if self.apagados.contains(n) => true,
            o => {
                // Una pertenencia (OCMD): escondida si todos sus grupos lo están.
                let d = self.doc.resolver(o);
                let Some(g) = d.dicc().and_then(|d| d.obtener("OCGs")) else { return false };
                match g {
                    Objeto::Ref(n, _) if self.apagados.contains(n) => true,
                    g => {
                        let l = self.doc.resolver(g);
                        l.lista().is_some_and(|l| {
                            !l.is_empty() && l.iter().all(|x| matches!(x, Objeto::Ref(n, _) if self.apagados.contains(n)))
                        })
                    }
                }
            }
        }
    }

    fn ejecutar(&mut self, datos: &[u8], recursos: &Rc<Dicc>, inicial: Estado, hondura: u32) {
        let mut lexico = Lexico::nuevo(datos, 0);
        let mut ops: Vec<Objeto> = Vec::new();
        let mut e = inicial;
        let mut pila: Vec<Estado> = Vec::new();
        let mut camino = Camino::default();
        let mut cortar: Option<Regla> = None;
        let (mut tm, mut tlm) = (Matriz::IDENTIDAD, Matriz::IDENTIDAD);
        let mut texto_de_recorte = Poligonos::default();
        let mut recortar_texto = false;
        let mut marcas: Vec<bool> = Vec::new();
        while let Some(o) = lexico.objeto() {
            let Objeto::Palabra(op) = o else {
                if ops.len() < 256 {
                    ops.push(o);
                }
                continue;
            };
            self.pasos += 1;
            if self.pasos > PASOS {
                self.avisar("una página con demasiado contenido: va cortada");
                return;
            }
            let oculto = marcas.iter().any(|&m| m);
            match &*op {
                "q" => {
                    if pila.len() < 512 {
                        pila.push(e.clone());
                    }
                }
                "Q" => {
                    if let Some(a) = pila.pop() {
                        e = a;
                    }
                }
                "cm" => {
                    if let Some(m) = matriz_de(&ultimos::<6>(&ops)) {
                        e.ctm = m.luego(&e.ctm);
                    }
                }
                "w" => e.pluma.grosor = ultimos::<1>(&ops)[0].max(0.0),
                "J" => {
                    e.pluma.extremo = match ultimos::<1>(&ops)[0] as i64 {
                        1 => Extremo::Redondo,
                        2 => Extremo::Cuadrado,
                        _ => Extremo::Romo,
                    }
                }
                "j" => {
                    e.pluma.union = match ultimos::<1>(&ops)[0] as i64 {
                        1 => Union::Redonda,
                        2 => Union::Bisel,
                        _ => Union::Inglete,
                    }
                }
                "M" => e.pluma.limite_inglete = ultimos::<1>(&ops)[0].max(1.0),
                "d" => {
                    let n = ops.len();
                    if n >= 2 {
                        e.pluma.guiones = self.doc.numeros(&ops[n - 2]);
                        e.pluma.guiones.truncate(32);
                        e.pluma.fase = ops[n - 1].numero().unwrap_or(0.0);
                    }
                }
                "ri" | "i" => {}
                "gs" => {
                    if let Some(n) = ops.last().and_then(Objeto::nombre)
                        && let Some(g) = self.recurso(recursos, "ExtGState", n)
                    {
                        self.estado_extendido(&g, recursos, &mut e, hondura);
                    }
                }
                "m" => {
                    let [x, y] = ultimos(&ops);
                    camino.mover(x, y);
                }
                "l" => {
                    let [x, y] = ultimos(&ops);
                    camino.linea(x, y);
                }
                "c" => {
                    let [a, b, c, d, x, y] = ultimos(&ops);
                    camino.curva(a, b, c, d, x, y);
                }
                "v" => {
                    let [c, d, x, y] = ultimos(&ops);
                    let (a, b) = camino.actual.unwrap_or((c, d));
                    camino.curva(a, b, c, d, x, y);
                }
                "y" => {
                    let [a, b, x, y] = ultimos(&ops);
                    camino.curva(a, b, x, y, x, y);
                }
                "h" => camino.cerrar(),
                "re" => {
                    let [x, y, w, h] = ultimos(&ops);
                    camino.rectangulo(x, y, w, h);
                }
                "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
                    if matches!(&*op, "s" | "b" | "b*") {
                        camino.cerrar();
                    }
                    let regla = if op.ends_with('*') { Regla::ParImpar } else { Regla::Enrollado };
                    if !oculto {
                        if matches!(&*op, "f" | "F" | "f*" | "B" | "B*" | "b" | "b*") {
                            let p = camino.poligonos(&e.ctm);
                            self.rellenar(&p, regla, &e, recursos, hondura);
                        }
                        if matches!(&*op, "S" | "s" | "B" | "B*" | "b" | "b*") {
                            let p = trazar(&camino, &e.ctm, &e.pluma);
                            self.pintar_linea(&p, &e, recursos, hondura);
                        }
                    }
                    if let Some(r) = cortar.take() {
                        let p = camino.poligonos(&e.ctm);
                        e.recorte = self.lienzo.cortar(&p, r, &e.recorte);
                        e.sin_mascara = e.sin_mascara.take().map(|s| self.lienzo.cortar(&p, r, &s));
                    }
                    camino.limpiar();
                }
                "W" => cortar = Some(Regla::Enrollado),
                "W*" => cortar = Some(Regla::ParImpar),
                "g" | "rg" | "k" | "G" | "RG" | "K" if !e.color_fijo => {
                    let espacio = match &*op {
                        "g" | "G" => Espacio::Gris,
                        "rg" | "RG" => Espacio::Rgb,
                        _ => Espacio::Cmyk,
                    };
                    let mut c = Color::de(espacio);
                    let n = c.espacio.componentes();
                    let desde = ops.len().saturating_sub(n);
                    c.componentes = ops[desde..].iter().map(|o| o.numero().unwrap_or(0.0)).collect();
                    c.rgb = c.espacio.a_rgb(&c.componentes);
                    if op.starts_with(|c: char| c.is_ascii_uppercase()) { e.linea = c } else { e.relleno = c }
                }
                "cs" | "CS" if !e.color_fijo => {
                    if let Some(n) = ops.last() {
                        match colores::leer(self.doc, n, recursos, 0) {
                            Ok(espacio) => {
                                let c = Color::de(espacio);
                                if &*op == "CS" { e.linea = c } else { e.relleno = c }
                            }
                            Err(err) => self.avisar(err),
                        }
                    }
                }
                "sc" | "scn" | "SC" | "SCN" if !e.color_fijo => {
                    let c = if op.starts_with('S') { &mut e.linea } else { &mut e.relleno };
                    c.patron = None;
                    let mut n = ops.len();
                    if let Some(Objeto::Nombre(p)) = ops.last() {
                        c.patron = Some(p.clone());
                        n -= 1;
                    }
                    c.componentes = ops[..n].iter().map(|o| o.numero().unwrap_or(0.0)).collect();
                    c.rgb = c.espacio.a_rgb(&c.componentes);
                }
                "sh" => {
                    if !oculto
                        && let Some(n) = ops.last().and_then(Objeto::nombre)
                        && let Some(s) = self.recurso(recursos, "Shading", n)
                    {
                        let donde = sombreados::Donde { recorte: &e.recorte, opacidad: e.alfa, mezcla: e.mezcla };
                        if let Err(err) = sombreados::pintar(self.doc, self.lienzo, &s, recursos, e.ctm, donde, false) {
                            self.avisar(err);
                        }
                    }
                }
                "Do" => {
                    if !oculto && let Some(n) = ops.last().and_then(Objeto::nombre) {
                        if let Some(o) = self.recurso(recursos, "XObject", n) {
                            self.objeto_externo(&o, recursos, &e, hondura);
                        }
                    }
                }
                "BI" => self.imagen_en_linea(&mut lexico, recursos, &e, oculto),
                "BT" => {
                    (tm, tlm) = (Matriz::IDENTIDAD, Matriz::IDENTIDAD);
                    texto_de_recorte = Poligonos::default();
                    recortar_texto = false;
                }
                "ET" => {
                    if recortar_texto {
                        e.recorte = self.lienzo.cortar(&texto_de_recorte, Regla::Enrollado, &e.recorte);
                        texto_de_recorte = Poligonos::default();
                        recortar_texto = false;
                    }
                }
                "Tc" => e.entre_letras = ultimos::<1>(&ops)[0],
                "Tw" => e.entre_palabras = ultimos::<1>(&ops)[0],
                "Tz" => e.escala_h = ultimos::<1>(&ops)[0] / 100.0,
                "TL" => e.interlinea = ultimos::<1>(&ops)[0],
                "Tr" => e.modo = ultimos::<1>(&ops)[0] as i64,
                "Ts" => e.elevacion = ultimos::<1>(&ops)[0],
                "Tf" => {
                    let n = ops.len();
                    if n >= 2 {
                        e.cuerpo = ops[n - 1].numero().unwrap_or(1.0);
                        e.letra = ops[n - 2].nombre().and_then(|f| self.letra(recursos, f));
                    }
                }
                "Td" | "TD" => {
                    let [x, y] = ultimos(&ops);
                    if &*op == "TD" {
                        e.interlinea = -y;
                    }
                    tlm = Matriz::traslacion(x, y).luego(&tlm);
                    tm = tlm;
                }
                "Tm" => {
                    if let Some(m) = matriz_de(&ultimos::<6>(&ops)) {
                        (tm, tlm) = (m, m);
                    }
                }
                "T*" => {
                    tlm = Matriz::traslacion(0.0, -e.interlinea).luego(&tlm);
                    tm = tlm;
                }
                "Tj" | "TJ" | "'" | "\"" => {
                    if matches!(&*op, "'" | "\"") {
                        if &*op == "\"" && ops.len() >= 3 {
                            e.entre_palabras = ops[ops.len() - 3].numero().unwrap_or(0.0);
                            e.entre_letras = ops[ops.len() - 2].numero().unwrap_or(0.0);
                        }
                        tlm = Matriz::traslacion(0.0, -e.interlinea).luego(&tlm);
                        tm = tlm;
                    }
                    let trozos: Vec<Objeto> = match ops.last() {
                        Some(Objeto::Lista(l)) => l.iter().cloned().collect(),
                        Some(o) => alloc::vec![o.clone()],
                        None => Vec::new(),
                    };
                    for t in &trozos {
                        match t {
                            Objeto::Cadena(s) => {
                                let recorte = (e.modo >= 4).then_some(&mut texto_de_recorte);
                                recortar_texto |= recorte.is_some();
                                self.mostrar(s, &e, &mut tm, recorte, oculto, recursos, hondura);
                            }
                            t => {
                                if let Some(n) = t.numero() {
                                    let d = -n / 1000.0 * e.cuerpo;
                                    let vertical = e.letra.as_ref().is_some_and(|l| l.vertical);
                                    let paso = if vertical {
                                        Matriz::traslacion(0.0, d)
                                    } else {
                                        Matriz::traslacion(d * e.escala_h, 0.0)
                                    };
                                    tm = paso.luego(&tm);
                                }
                            }
                        }
                    }
                }
                // Un glifo de Type 3 sin color propio (`d1`) usa el de fuera.
                "d1" => e.color_fijo = true,
                "d0" => {}
                "BMC" => marcas.push(false),
                "BDC" => {
                    let n = ops.len();
                    let apagada = n >= 2
                        && ops[n - 2].nombre() == Some("OC")
                        && ops[n - 1]
                            .nombre()
                            .and_then(|p| self.recurso(recursos, "Properties", p))
                            .is_some_and(|o| self.escondido(&o));
                    if marcas.len() < 512 {
                        marcas.push(apagada);
                    }
                }
                "EMC" => {
                    marcas.pop();
                }
                _ => {}
            }
            ops.clear();
        }
    }

    fn estado_extendido(&mut self, g: &Objeto, recursos: &Rc<Dicc>, e: &mut Estado, hondura: u32) {
        let g = self.doc.resolver(g);
        let Some(d) = g.dicc() else { return };
        let numero = |k: &str| self.doc.de(d, k).numero();
        if let Some(v) = numero("LW") {
            e.pluma.grosor = v.max(0.0);
        }
        if let Some(v) = numero("ca") {
            e.alfa = a_byte(v);
        }
        if let Some(v) = numero("CA") {
            e.alfa_linea = a_byte(v);
        }
        let modo = self.doc.de(d, "BM");
        let modo = modo.nombre().or_else(|| modo.lista().and_then(|l| l.first()).and_then(Objeto::nombre));
        if let Some(m) = modo {
            e.mezcla = match m {
                "Normal" | "Compatible" => Mezcla::Normal,
                "Multiply" => Mezcla::Multiplicar,
                "Screen" => Mezcla::Pantalla,
                "Darken" => Mezcla::Oscurecer,
                "Lighten" => Mezcla::Aclarar,
                otro => {
                    self.avisar(alloc::format!("el modo de mezcla {otro} va como normal"));
                    Mezcla::Normal
                }
            };
        }
        match self.doc.de(d, "SMask") {
            Objeto::Nombre(n) if &*n == "None" => {
                if let Some(r) = e.sin_mascara.take() {
                    e.recorte = r;
                }
            }
            Objeto::Dicc(s) => self.mascara_suave(&s, recursos, e, hondura),
            _ => {}
        }
    }

    /// Una máscara suave de luminosidad: el grupo se dibuja aparte, en gris.
    fn mascara_suave(&mut self, s: &Dicc, recursos: &Rc<Dicc>, e: &mut Estado, hondura: u32) {
        if self.doc.de(s, "S").nombre() != Some("Luminosity") {
            self.avisar("una máscara de transparencia por forma no se aplica");
            return;
        }
        let Objeto::Flujo(grupo) = self.doc.de(s, "G") else { return };
        let Ok(mut aparte) = Lienzo::nuevo(self.lienzo.ancho(), self.lienzo.alto(), true) else {
            self.avisar("sin memoria para una máscara de transparencia");
            return;
        };
        aparte.llenar(0);
        let limpio = e.sin_mascara.clone().unwrap_or_else(|| e.recorte.clone());
        let mut dentro = self.inicial(e.ctm);
        dentro.recorte = limpio.clone();
        let hoja = core::mem::replace(&mut *self.lienzo, aparte);
        self.formulario(&grupo, recursos, dentro, hondura + 1);
        let mascara = core::mem::replace(&mut *self.lienzo, hoja);
        e.recorte = self.lienzo.enmascarar(&mascara, &limpio);
        e.sin_mascara = Some(limpio);
    }

    fn rellenar(&mut self, p: &Poligonos, regla: Regla, e: &Estado, recursos: &Rc<Dicc>, hondura: u32) {
        match &e.relleno.patron {
            Some(n) => {
                let recorte = self.lienzo.cortar(p, regla, &e.recorte);
                self.patron(n, &e.relleno, e.alfa, recorte, e, recursos, hondura);
            }
            None => self.lienzo.rellenar(p, regla, tinta(&e.relleno, e.alfa, e.mezcla), &e.recorte),
        }
    }

    fn pintar_linea(&mut self, p: &Poligonos, e: &Estado, recursos: &Rc<Dicc>, hondura: u32) {
        match &e.linea.patron {
            Some(n) => {
                let recorte = self.lienzo.cortar(p, Regla::Enrollado, &e.recorte);
                self.patron(n, &e.linea, e.alfa_linea, recorte, e, recursos, hondura);
            }
            None => self.lienzo.rellenar(p, Regla::Enrollado, tinta(&e.linea, e.alfa_linea, e.mezcla), &e.recorte),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn patron(&mut self, nombre: &str, color: &Color, alfa: u8, recorte: Recorte, e: &Estado, recursos: &Rc<Dicc>, hondura: u32) {
        if recorte.x1 <= recorte.x0 || recorte.y1 <= recorte.y0 || hondura >= HONDURA {
            return;
        }
        let Some(p) = self.recurso(recursos, "Pattern", nombre) else { return };
        let p = self.doc.resolver(&p);
        let Some(d) = p.dicc() else { return };
        let propia = matriz_de(&self.doc.numeros(&self.doc.de(d, "Matrix"))).unwrap_or(Matriz::IDENTIDAD);
        let m = propia.luego(&e.base);
        if self.doc.de(d, "PatternType").entero() == Some(2) {
            let Some(s) = d.obtener("Shading") else { return };
            let donde = sombreados::Donde { recorte: &recorte, opacidad: alfa, mezcla: e.mezcla };
            if let Err(err) = sombreados::pintar(self.doc, self.lienzo, s, recursos, m, donde, true) {
                self.avisar(err);
            }
            return;
        }
        let Objeto::Flujo(f) = &p else { return };
        let caja_de_tesela = self.doc.numeros(&self.doc.de(d, "BBox"));
        let &[bx0, by0, bx1, by1] = &caja_de_tesela[..] else { return };
        let px = crate::numeros::absoluto(self.doc.de(d, "XStep").numero().unwrap_or(0.0));
        let py = crate::numeros::absoluto(self.doc.de(d, "YStep").numero().unwrap_or(0.0));
        let Some(inv) = m.inversa() else { return };
        if !(px > 0.0 && py > 0.0) {
            return;
        }
        // Qué teselas tocan la zona.
        let (rx0, ry0, rx1, ry1) = (recorte.x0 as f64, recorte.y0 as f64, recorte.x1 as f64, recorte.y1 as f64);
        let (mut ux0, mut uy0, mut ux1, mut uy1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in [inv.aplicar(rx0, ry0), inv.aplicar(rx1, ry0), inv.aplicar(rx0, ry1), inv.aplicar(rx1, ry1)] {
            (ux0, uy0, ux1, uy1) = (ux0.min(x), uy0.min(y), ux1.max(x), uy1.max(y));
        }
        let (i0, i1) = (piso((ux0 - bx1.max(bx0)) / px), techo((ux1 - bx0.min(bx1)) / px));
        let (j0, j1) = (piso((uy0 - by1.max(by0)) / py), techo((uy1 - by0.min(by1)) / py));
        let sin_color = self.doc.de(d, "PaintType").entero() == Some(2);
        if !((i1 - i0 + 1.0) * (j1 - j0 + 1.0) <= TESELAS) {
            self.avisar("un patrón demasiado menudo va como color liso");
            let c = if sin_color { color.rgb } else { [160, 160, 160] };
            self.lienzo.sombrear(&recorte, alfa, e.mezcla, |_, _| Some(c));
            return;
        }
        let Ok(contenido) = self.doc.datos(f) else { return };
        let propios = match self.doc.de(d, "Resources") {
            Objeto::Dicc(r) => r,
            _ => recursos.clone(),
        };
        let mut j = j0;
        while j <= j1 && self.pasos <= PASOS {
            let mut i = i0;
            while i <= i1 && self.pasos <= PASOS {
                let ctm = Matriz::traslacion(i * px, j * py).luego(&m);
                let mut dentro = self.inicial(ctm);
                dentro.alfa = alfa;
                dentro.alfa_linea = alfa;
                dentro.mezcla = e.mezcla;
                dentro.recorte = self.lienzo.cortar(&caja(bx0, by0, bx1, by1, &ctm), Regla::Enrollado, &recorte);
                if sin_color {
                    let mut c = color.clone();
                    c.patron = None;
                    dentro.relleno = c.clone();
                    dentro.linea = c;
                    dentro.color_fijo = true;
                }
                self.ejecutar(&contenido.bytes, &propios, dentro, hondura + 1);
                self.pasos += 1;
                i += 1.0;
            }
            j += 1.0;
        }
    }

    fn letra(&mut self, recursos: &Dicc, nombre: &str) -> Option<Rc<Letra>> {
        let o = self.recurso(recursos, "Font", nombre)?;
        let numero = match o {
            Objeto::Ref(n, _) => Some(n),
            _ => None,
        };
        if let Some(l) = numero.and_then(|n| self.letras.get(&n)) {
            return Some(l.clone());
        }
        let d = self.doc.resolver(&o);
        let letra = Rc::new(Letra::leer(self.doc, d.dicc()?));
        if let Some(a) = &letra.aviso {
            self.avisar(a.clone());
        }
        if let Some(n) = numero {
            if self.letras.len() > 500 {
                self.letras.clear();
            }
            self.letras.insert(n, letra.clone());
        }
        Some(letra)
    }

    /// Muestra una cadena y avanza la matriz de texto (§9.4.4).
    fn mostrar(
        &mut self,
        s: &[u8],
        e: &Estado,
        tm: &mut Matriz,
        mut recorte: Option<&mut Poligonos>,
        oculto: bool,
        recursos: &Rc<Dicc>,
        hondura: u32,
    ) {
        let Some(letra) = e.letra.clone() else { return };
        let mut resto = s;
        let mut camino = Camino::default();
        while !resto.is_empty() {
            let (codigo, cid, largo) = letra.siguiente(resto);
            resto = &resto[largo.clamp(1, resto.len())..];
            self.pasos += 1;
            if self.pasos > PASOS {
                return;
            }
            let texto = Matriz::nueva(e.cuerpo * e.escala_h, 0.0, 0.0, e.cuerpo, 0.0, e.elevacion);
            let mut m = texto.luego(tm).luego(&e.ctm);
            let ancho_w = letra.ancho_declarado(codigo, cid);
            if letra.vertical {
                // El origen vertical: centrado y 0,88 más abajo (DW2 de siempre).
                m = Matriz::traslacion(-ancho_w.unwrap_or(1.0) / 2.0, -0.88).luego(&m);
            }
            camino.limpiar();
            let pinta = !oculto && !matches!(e.modo, 3 | 7);
            let ancho = if let Programa::Tipo3 { procedimientos, matriz, recursos: suyos } = &letra.programa {
                if pinta
                    && hondura < HONDURA
                    && let Some(n) = letra.nombre(codigo)
                    && let Some(dibujo) = procedimientos.obtener(n)
                {
                    let mut dentro = e.clone();
                    dentro.ctm = matriz.luego(&m);
                    dentro.base = dentro.ctm;
                    dentro.letra = None;
                    match self.doc.contenido(dibujo) {
                        Ok(bytes) => self.ejecutar(&bytes, suyos, dentro, hondura + 1),
                        Err(err) => self.avisar(err),
                    }
                }
                ancho_w.unwrap_or(0.0)
            } else {
                let ancho = letra.trazar(codigo, cid, &m, &mut camino);
                if !camino.vacio() {
                    if pinta && matches!(e.modo, 0 | 2 | 4 | 6) {
                        let p = camino.poligonos(&Matriz::IDENTIDAD);
                        self.rellenar(&p, Regla::Enrollado, e, recursos, hondura);
                    }
                    if pinta && matches!(e.modo, 1 | 2 | 5 | 6) {
                        // El grosor va en unidades del usuario.
                        let mut pluma = e.pluma.clone();
                        pluma.grosor *= e.ctm.dilatacion() / core::f64::consts::SQRT_2;
                        let p = trazar(&camino, &Matriz::IDENTIDAD, &pluma);
                        self.pintar_linea(&p, e, recursos, hondura);
                    }
                    if let Some(r) = &mut recorte {
                        for (q, _) in camino.quebradas(&Matriz::IDENTIDAD) {
                            r.agregar(&q);
                        }
                    }
                }
                ancho
            };
            let palabra = if largo == 1 && codigo == 32 { e.entre_palabras } else { 0.0 };
            let paso = if letra.vertical {
                Matriz::traslacion(0.0, -e.cuerpo + e.entre_letras + palabra)
            } else {
                Matriz::traslacion((ancho * e.cuerpo + e.entre_letras + palabra) * e.escala_h, 0.0)
            };
            *tm = paso.luego(tm);
        }
    }

    fn poner_imagen(&mut self, img: &Imagen, e: &Estado) {
        let m = Matriz::nueva(1.0 / f64::from(img.ancho), 0.0, 0.0, -1.0 / f64::from(img.alto), 0.0, 1.0).luego(&e.ctm);
        self.lienzo.imagen(img, m, e.alfa, e.mezcla, &e.recorte);
    }

    fn objeto_externo(&mut self, o: &Objeto, recursos: &Rc<Dicc>, e: &Estado, hondura: u32) {
        let numero = match o {
            Objeto::Ref(n, _) => Some(*n),
            _ => None,
        };
        if let Some(img) = numero.and_then(|n| self.imagenes.get(&n)).cloned() {
            self.poner_imagen(&img, e);
            return;
        }
        let Objeto::Flujo(f) = self.doc.resolver(o) else { return };
        if let Some(oc) = f.dicc.obtener("OC")
            && self.escondido(oc)
        {
            return;
        }
        match self.doc.de(&f.dicc, "Subtype").nombre() {
            Some("Form") => self.formulario(&f, recursos, e.clone(), hondura + 1),
            Some("Image") => {
                let mascara = matches!(self.doc.de(&f.dicc, "ImageMask"), Objeto::Logico(true));
                let leida = self.doc.datos(&f).and_then(|d| imagenes::leer(self.doc, &f.dicc, d, recursos, e.relleno.rgb));
                match leida {
                    Ok(img) => {
                        self.poner_imagen(&img, e);
                        // Las máscaras dependen del color y no se guardan.
                        if let Some(n) = numero.filter(|_| !mascara) {
                            let bytes = img.datos.len() + img.alfa.as_ref().map_or(0, Vec::len);
                            if self.bytes_de_imagenes + bytes > 64 << 20 {
                                self.imagenes.clear();
                                self.bytes_de_imagenes = 0;
                            }
                            if bytes <= 64 << 20 {
                                self.bytes_de_imagenes += bytes;
                                self.imagenes.insert(n, Rc::new(img));
                            }
                        }
                    }
                    Err(err) => self.avisar(err),
                }
            }
            _ => {}
        }
    }

    /// `BI <pares> ID <datos> EI` (§8.9.7).
    fn imagen_en_linea(&mut self, l: &mut Lexico, recursos: &Rc<Dicc>, e: &Estado, oculto: bool) {
        let mut pares: Vec<(Rc<str>, Objeto)> = Vec::new();
        loop {
            match l.objeto() {
                Some(Objeto::Palabra(p)) if &*p == "ID" => break,
                Some(Objeto::Nombre(k)) => {
                    let Some(v) = l.objeto() else { return };
                    if pares.len() < 64 {
                        pares.push((k, v));
                    }
                }
                Some(_) => {}
                None => return,
            }
        }
        let d = Dicc(pares);
        let desde = (l.pos + 1).min(l.d.len());
        let entero = |a: &str, b: &str| d.obtener(a).or_else(|| d.obtener(b)).and_then(Objeto::entero);
        // Sin filtro el largo sale de las medidas; con él se busca el `EI`.
        let filtrada = d.obtener("F").or_else(|| d.obtener("Filter")).is_some();
        let calculado = if filtrada {
            None
        } else {
            let mascara = matches!(d.obtener("IM").or_else(|| d.obtener("ImageMask")), Some(Objeto::Logico(true)));
            let (bits, comps) = if mascara {
                (1, 1)
            } else {
                let cs = d.obtener("CS").or_else(|| d.obtener("ColorSpace"));
                let comps = cs.and_then(|c| colores::leer(self.doc, c, recursos, 0).ok()).map_or(1, |e| e.componentes());
                (entero("BPC", "BitsPerComponent").unwrap_or(8), comps as i64)
            };
            let fila = entero("W", "Width")
                .zip(entero("H", "Height"))
                .and_then(|(w, h)| w.checked_mul(comps)?.checked_mul(bits)?.checked_add(7).map(|b| (b / 8, h)));
            fila.and_then(|(f, h)| f.checked_mul(h)).and_then(|n| usize::try_from(n).ok())
        };
        let hasta = calculado.map(|n| desde.saturating_add(n).min(l.d.len())).unwrap_or_else(|| {
            (desde..l.d.len().saturating_sub(1))
                .find(|&i| {
                    &l.d[i..i + 2] == b"EI"
                        && (i == desde || es_blanco(l.d[i - 1]))
                        && l.d.get(i + 2).is_none_or(|&b| es_blanco(b))
                })
                .unwrap_or(l.d.len())
        });
        let datos = &l.d[desde..hasta];
        // Seguir después del `EI`.
        let mut despues = Lexico::nuevo(l.d, hasta);
        despues.saltar_blancos();
        l.pos = if l.d[despues.pos.min(l.d.len())..].starts_with(b"EI") { despues.pos + 2 } else { hasta };
        if oculto {
            return;
        }
        let leida = self
            .doc
            .filtrar(&d, datos.to_vec())
            .and_then(|datos| imagenes::leer(self.doc, &d, datos, recursos, e.relleno.rgb));
        match leida {
            Ok(img) => self.poner_imagen(&img, e),
            Err(err) => self.avisar(err),
        }
    }
}
