//! Árboles de cajas: barras, menús y paneles se describen como nodos, y la
//! vista los mide, los coloca, los pinta y dice qué hay bajo el puntero. Cada
//! nodo toma su aspecto de `[tipo.objeto:estado]`.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::efectos::Imagen;
use dibujo::entero::arcotangente;
use dibujo::formas::{CIRCULO, Forma};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;

use crate::valores::{Alinear, Modo};
use crate::{Animador, CLAVES, Caja, Recursos, medir_texto, pintar, pintar_texto};

/// Cómo se dibujan los valores de una gráfica.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClaseGrafica {
    #[default]
    Linea,
    Area,
    Barras,
}

/// Lo que un nodo muestra. Las `milesimas` van de 0 a 1000; en las gráficas,
/// el último valor es el más nuevo.
#[derive(Clone, Default)]
pub enum Que {
    #[default]
    Nada,
    Texto(String),
    /// Ruta de una imagen.
    Imagen(String),
    /// Un cuadro ya abierto, con su ancho y su alto.
    Pixeles(Rc<letras::imagen::Cuadro>, u32, u32),
    Progreso { milesimas: i32, vertical: bool },
    Deslizador { milesimas: i32, vertical: bool },
    Circular { milesimas: i32 },
    Grafica { valores: Vec<i32>, clase: ClaseGrafica },
}

impl PartialEq for Que {
    fn eq(&self, otro: &Que) -> bool {
        use Que::*;
        match (self, otro) {
            (Nada, Nada) => true,
            (Texto(a), Texto(b)) | (Imagen(a), Imagen(b)) => a == b,
            (Pixeles(a, w, h), Pixeles(b, x, y)) => Rc::ptr_eq(a, b) && (w, h) == (x, y),
            (Progreso { milesimas: a, vertical: v }, Progreso { milesimas: b, vertical: w })
            | (Deslizador { milesimas: a, vertical: v }, Deslizador { milesimas: b, vertical: w }) => (a, v) == (b, w),
            (Circular { milesimas: a }, Circular { milesimas: b }) => a == b,
            (Grafica { valores: a, clase: c }, Grafica { valores: b, clase: d }) => a == b && c == d,
            _ => false,
        }
    }
}

/// Un nodo. `clave` distinta de 0 es la que dan `golpe` y `rect_de`.
///
/// Estados con sentido propio, además de los de la configuración: `girar_90`,
/// `girar_180` y `girar_270` giran el texto.
#[derive(Clone, Default, PartialEq)]
pub struct Nodo {
    pub clave: u64,
    pub tipo: &'static str,
    pub objeto: String,
    pub estados: Vec<String>,
    pub que: Que,
    pub hijos: Vec<Nodo>,
    /// Los hijos van de arriba abajo (si no, de izquierda a derecha).
    pub vertical: bool,
    /// Toma el sitio que sobre a lo largo de su madre; la raíz, todo el hueco.
    pub crece: bool,
    /// Entre hijos, en las mismas unidades que las medidas de la configuración.
    pub separacion: i32,
    /// Todos los hijos ocupan el mismo sitio, uno sobre otro.
    pub encimar: bool,
}

impl Nodo {
    pub fn nuevo(clave: u64, tipo: &'static str, objeto: &str, que: Que) -> Nodo {
        Nodo { clave, tipo, objeto: String::from(objeto), que, ..Nodo::default() }
    }

    pub fn texto(clave: u64, tipo: &'static str, objeto: &str, texto: &str) -> Nodo {
        Nodo::nuevo(clave, tipo, objeto, Que::Texto(String::from(texto)))
    }

    pub fn caja(tipo: &'static str, objeto: &str, hijos: Vec<Nodo>) -> Nodo {
        Nodo { tipo, objeto: String::from(objeto), hijos, ..Nodo::default() }
    }
}

struct Puesto {
    id: u64,
    clave: u64,
    que: Que,
    caja: Caja,
    encima: Option<Caja>,
    apretado: Option<Caja>,
    /// 0 nada, 1 encima, 2 apretado.
    puntero: u8,
    /// Grados de giro del texto.
    giro: u16,
    madre: usize,
    /// El primer índice que ya no es suyo.
    fin: usize,
    vertical: bool,
    crece: bool,
    separacion: i32,
    encimar: bool,
    /// Lo que pide, sin el margen.
    natural: (i32, i32),
    /// Dónde queda, sin el margen.
    rect: Rect,
    /// Lo que se le deja pintar cuando su madre no tenía sitio.
    recorte: Option<Rect>,
}

/// Un árbol ya medido y colocado.
#[derive(Default)]
pub struct Vista {
    nodos: Vec<Puesto>,
    animador: Animador,
    puntero: Option<(i32, i32)>,
    apretado: bool,
    giro: Vec<u32>,
}

fn mezcla(a: u64, b: &[u8]) -> u64 {
    b.iter().fold(a ^ 0xff, |f, &x| (f ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
}

/// Con qué se resolvió una caja: el sello de la configuración, la escala, el tipo, el
/// objeto y los estados en orden (con el que se probaba al final).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pedida {
    sello: u64,
    escala: i32,
    tipo: &'static str,
    objeto: String,
    estados: Vec<String>,
    extra: &'static str,
}

/// Cuántas cajas resueltas se guardan.
const CAJAS: usize = 512;

/// La caja del nodo; con `extra`, solo si en ese estado pide algo distinto. Leer sus
/// claves de la configuración cuesta: se hace una vez.
fn caja_guardada(n: &Nodo, extra: &'static str, a: &Ajustes, r: &mut Recursos, escala: i32) -> Option<Caja> {
    let es = |(p, _): &(Pedida, Option<Caja>)| {
        (p.sello, p.escala, p.tipo, p.extra) == (a.sello(), escala, n.tipo, extra) && p.objeto == n.objeto && p.estados == n.estados
    };
    if let Some((_, c)) = r.cajas.iter().find(|c| es(c)) {
        return c.clone();
    }
    let caja = match extra {
        "" => Some(caja_de(n, None, a, r, escala)),
        e => cambia_con(n, e, a).then(|| caja_de(n, Some(e), a, r, escala)),
    };
    if r.cajas.len() >= CAJAS {
        // Primero las de una configuración que ya no rige.
        r.cajas.retain(|c| c.0.sello == a.sello());
        if r.cajas.len() >= CAJAS {
            r.cajas.drain(..CAJAS / 4);
        }
    }
    let pedida = Pedida { sello: a.sello(), escala, tipo: n.tipo, objeto: n.objeto.clone(), estados: n.estados.clone(), extra };
    r.cajas.push((pedida, caja.clone()));
    caja
}

/// La caja de `tipo.objeto` con esos estados puestos en orden.
fn caja_de(n: &Nodo, extra: Option<&str>, a: &Ajustes, r: &mut Recursos, escala: i32) -> Caja {
    let base = a.objeto(n.tipo, &n.objeto, "");
    let mut c = Caja::de(&base, escala, r);
    let mut cambio = false;
    for estado in n.estados.iter().map(String::as_str).chain(extra) {
        let o = a.objeto(n.tipo, &n.objeto, estado);
        for clave in CLAVES {
            if let Some(v) = o.texto(clave)
                && base.texto(clave) != Some(v)
            {
                match c.aplicar(clave, v, r) {
                    Ok(()) => cambio = true,
                    Err(e) => r.decir(alloc::format!("{}.{}:{estado}.{clave}: {e}", n.tipo, n.objeto)),
                }
            }
        }
    }
    if cambio {
        c.letra_hecha = Some(r.letra(&c.letra));
    }
    c
}

/// Si la configuración pide algo distinto en ese estado.
fn cambia_con(n: &Nodo, estado: &str, a: &Ajustes) -> bool {
    let base = a.objeto(n.tipo, &n.objeto, "");
    let o = a.objeto(n.tipo, &n.objeto, estado);
    CLAVES.iter().any(|c| o.texto(c).is_some_and(|v| base.texto(c) != Some(v)))
}

fn margenes(c: &Caja) -> (i32, i32) {
    (c.margen[1] + c.margen[3], c.margen[0] + c.margen[2])
}

/// `dentro`, crecido sobre el relleno de `c` hasta que quepa algo de `pide`: a lo alto,
/// entero; a lo ancho, que se puede acortar, al menos tanto como es de alto.
pub(crate) fn ceder(c: &Caja, r: Rect, dentro: Rect, pide: (i32, i32)) -> Rect {
    let eje = |inicio: i32, largo: i32, pide: i32, desde: i32, hasta: i32| {
        let tope = (hasta - desde).max(0);
        let nuevo = pide.min(tope).max(largo.min(tope));
        if largo >= nuevo {
            return (inicio, largo);
        }
        ((inicio + (largo - nuevo) / 2).clamp(desde, (hasta - nuevo).max(desde)), nuevo)
    };
    let (x, ancho) = eje(dentro.x, dentro.ancho, pide.0.min(pide.1), r.x + c.borde[3], r.derecha() - c.borde[1]);
    let (y, alto) = eje(dentro.y, dentro.alto, pide.1, r.y + c.borde[0], r.abajo() - c.borde[2]);
    Rect::nuevo(x, y, ancho, alto)
}

/// El tope común que deja la suma de `pedidos` en `hueco`: los que piden menos
/// se quedan como están.
fn tope(pedidos: &mut [i32], hueco: i32) -> i32 {
    pedidos.sort_unstable();
    let mut queda = hueco.max(0);
    let n = pedidos.len();
    for (i, &p) in pedidos.iter().enumerate() {
        let parte = queda / (n - i) as i32;
        if p > parte {
            return parte;
        }
        queda -= p;
    }
    i32::MAX
}

impl Vista {
    fn hijos(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let fin = self.nodos[i].fin;
        let mut j = i + 1;
        core::iter::from_fn(move || {
            (j < fin).then(|| {
                let k = j;
                j = self.nodos[k].fin;
                k
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn aplanar(&mut self, n: Nodo, madre: usize, ruta: u64, a: &Ajustes, r: &mut Recursos, escala: i32) {
        let caja = caja_guardada(&n, "", a, r, escala).unwrap_or_else(|| Caja::vacia(escala));
        let encima = caja_guardada(&n, "encima", a, r, escala);
        let apretado = caja_guardada(&n, "apretado", a, r, escala);
        let giro = n.estados.iter().find_map(|e| e.strip_prefix("girar_")?.parse::<u16>().ok()).unwrap_or(0);
        let mut id = mezcla(mezcla(ruta, n.tipo.as_bytes()), n.objeto.as_bytes());
        id = mezcla(id, &n.clave.to_le_bytes());
        // Hermanos iguales: se distinguen por su orden.
        while self.nodos.iter().any(|p| p.id == id) {
            id = mezcla(id, b"+");
        }
        let i = self.nodos.len();
        self.nodos.push(Puesto {
            id,
            clave: n.clave,
            que: n.que,
            caja,
            encima,
            apretado,
            puntero: 0,
            giro: giro % 360,
            madre,
            fin: i + 1,
            vertical: n.vertical,
            crece: n.crece,
            separacion: (i64::from(n.separacion.clamp(0, 4096)) * i64::from(escala) / 100) as i32,
            encimar: n.encimar,
            natural: (0, 0),
            rect: Rect::default(),
            recorte: None,
        });
        for h in n.hijos {
            if self.nodos.len() >= 4096 {
                break;
            }
            self.aplanar(h, i, id, a, r, escala);
        }
        self.nodos[i].fin = self.nodos.len();
    }

    fn medir(&mut self, i: usize, r: &mut Recursos, escala: i32) {
        let px = |n: i32| (i64::from(n) * i64::from(escala) / 100) as i32;
        let p = &self.nodos[i];
        let c = &p.caja;
        let lados = c.borde[1] + c.borde[3] + c.relleno[1] + c.relleno[3];
        let altos = c.borde[0] + c.borde[2] + c.relleno[0] + c.relleno[2];
        let (mut ancho, mut alto) = match &p.que {
            Que::Nada => (0, 0),
            Que::Texto(t) => {
                let (w, h) = medir_texto(t, c, r);
                if p.giro == 90 || p.giro == 270 { (h, w) } else { (w, h) }
            }
            Que::Imagen(ruta) => {
                let ruta: Rc<str> = Rc::from(ruta.as_str());
                match r.abrir(&ruta) {
                    Some(img) => {
                        let (w, h) = (i64::from(img.ancho.max(1)), i64::from(img.alto.max(1)));
                        let fijo = |v: Option<i32>, resta: i32| v.map(|v| i64::from((v - resta).max(0)));
                        match (fijo(c.ancho, lados), fijo(c.alto, altos)) {
                            (Some(a), Some(b)) => (a as i32, b as i32),
                            (Some(a), None) => (a as i32, (h * a / w) as i32),
                            (None, Some(b)) => ((w * b / h) as i32, b as i32),
                            (None, None) => (px(w.min(4096) as i32), px(h.min(4096) as i32)),
                        }
                    }
                    None => (0, 0),
                }
            }
            Que::Pixeles(_, w, h) => (px((*w).min(4096) as i32), px((*h).min(4096) as i32)),
            Que::Progreso { vertical: false, .. } => (px(100), px(8)),
            Que::Progreso { vertical: true, .. } => (px(8), px(100)),
            Que::Deslizador { vertical: false, .. } => (px(100), px(16)),
            Que::Deslizador { vertical: true, .. } => (px(16), px(100)),
            Que::Circular { .. } => (px(24), px(24)),
            Que::Grafica { .. } => (px(60), px(20)),
        };
        let (mut largo, mut grueso, mut n) = (0i32, 0i32, 0);
        for h in self.hijos(i) {
            let q = &self.nodos[h];
            let (mx, my) = margenes(&q.caja);
            let (w, hh) = (q.natural.0 + mx, q.natural.1 + my);
            let (a, b) = if p.vertical { (hh, w) } else { (w, hh) };
            if p.encimar {
                largo = largo.max(a);
            } else {
                largo = largo.saturating_add(a);
                if a > 0 {
                    n += 1;
                }
            }
            grueso = grueso.max(b);
        }
        if !p.encimar && n > 1 {
            largo = largo.saturating_add(p.separacion * (n - 1));
        }
        let (w, h) = if p.vertical { (grueso, largo) } else { (largo, grueso) };
        ancho = ancho.max(w);
        alto = alto.max(h);
        let medida = c.medida(ancho, alto);
        self.nodos[i].natural = medida;
    }

    fn colocar(&mut self, i: usize) {
        let p = &self.nodos[i];
        let dentro = p.caja.dentro(p.rect);
        let (vertical, encimar, separacion, alinear, recorte) =
            (p.vertical, p.encimar, p.separacion, p.caja.alinear, p.recorte);
        let hijos: Vec<usize> = self.hijos(i).collect();
        if hijos.is_empty() {
            return;
        }
        // El hijo más grande va antes que el relleno: si no caben los dos, cede él.
        let (mut pide_x, mut pide_y) = (0, 0);
        for &h in &hijos {
            let q = &self.nodos[h];
            let (mx, my) = margenes(&q.caja);
            (pide_x, pide_y) = (pide_x.max(q.natural.0.saturating_add(mx)), pide_y.max(q.natural.1.saturating_add(my)));
        }
        let dentro = ceder(&self.nodos[i].caja, self.nodos[i].rect, dentro, (pide_x, pide_y));
        let principal = |v: (i32, i32)| if vertical { v.1 } else { v.0 };
        let hueco = principal((dentro.ancho.max(0), dentro.alto.max(0)));
        let pedidos: Vec<i32> = hijos
            .iter()
            .map(|&h| principal(self.nodos[h].natural) + principal(margenes(&self.nodos[h].caja)))
            .collect();
        let visibles = hijos.iter().zip(&pedidos).filter(|(h, p)| **p > 0 || self.nodos[**h].crece).count() as i32;
        let huecos = if encimar { 0 } else { separacion * (visibles - 1).max(0) };
        let suma: i32 = pedidos.iter().fold(0, |a, &b| a.saturating_add(b));
        let crecen = hijos.iter().filter(|&&h| self.nodos[h].crece).count() as i32;
        let sobra = hueco - huecos - suma;
        let limite = if !encimar && sobra < 0 { tope(&mut pedidos.clone(), hueco - huecos) } else { i32::MAX };
        let apretada = !encimar && sobra < 0;
        let mut pos = match alinear {
            Alinear::Centro if crecen == 0 && sobra > 0 && !encimar => sobra / 2,
            Alinear::Derecha if crecen == 0 && sobra > 0 && !encimar => sobra,
            _ => 0,
        };
        let (mut repartido, mut van) = (0, 0);
        for (k, &h) in hijos.iter().enumerate() {
            let q = &self.nodos[h];
            let m = q.caja.margen;
            let (mx, my) = margenes(&q.caja);
            let mut largo = pedidos[k].min(limite);
            if q.crece && !encimar && sobra > 0 {
                van += 1;
                // El resto de la división cae en el último.
                let parte = if van == crecen { sobra - repartido } else { sobra / crecen };
                repartido += parte;
                largo += parte;
            }
            if encimar && q.crece {
                largo = hueco;
            }
            let largo_caja = (largo - principal((mx, my))).max(0);
            let cruz_hueco = if vertical { dentro.ancho - mx } else { dentro.alto - my }.max(0);
            let fijo = if vertical { q.caja.ancho } else { q.caja.alto };
            let maximo = if vertical { q.caja.ancho_maximo } else { q.caja.alto_maximo };
            let cruz = fijo.unwrap_or(cruz_hueco).min(maximo.unwrap_or(i32::MAX)).min(cruz_hueco);
            let corre = (cruz_hueco - cruz) / 2;
            let rect = if vertical {
                Rect::nuevo(dentro.x + m[3] + corre, dentro.y + pos + m[0], cruz, largo_caja)
            } else {
                Rect::nuevo(dentro.x + pos + m[3], dentro.y + m[0] + corre, largo_caja, cruz)
            };
            let q = &mut self.nodos[h];
            q.rect = rect;
            q.recorte = match (apretada, recorte) {
                (true, Some(r)) => Some(r.cruzar(&dentro)),
                (true, None) => Some(dentro),
                (false, r) => r,
            };
            if !encimar && (pedidos[k] > 0 || largo > 0) {
                pos = pos.saturating_add(largo + separacion);
            }
        }
    }

    /// Mide y coloca el árbol en `hueco`; devuelve lo que ocupa, con el margen
    /// de la raíz.
    #[allow(clippy::too_many_arguments)]
    pub fn poner(
        &mut self,
        raiz: Nodo,
        hueco: (i32, i32),
        a: &Ajustes,
        r: &mut Recursos,
        escala_c: i32,
        ahora_ms: u64,
    ) -> (i32, i32) {
        let antes: Vec<u64> = self.nodos.iter().map(|p| p.id).collect();
        self.nodos.clear();
        self.aplanar(raiz, 0, 0xcbf2_9ce4_8422_2325, a, r, escala_c);
        for i in (0..self.nodos.len()).rev() {
            self.medir(i, r, escala_c);
        }
        let p = &mut self.nodos[0];
        let m = p.caja.margen;
        let (mx, my) = margenes(&p.caja);
        let libre = ((hueco.0 - mx).max(0), (hueco.1 - my).max(0));
        let (ancho, alto) =
            if p.crece { libre } else { (p.natural.0.min(libre.0), p.natural.1.min(libre.1)) };
        p.rect = Rect::nuevo(m[3], m[0], ancho, alto);
        for i in 0..self.nodos.len() {
            self.colocar(i);
        }
        for id in antes {
            if !self.nodos.iter().any(|p| p.id == id) {
                self.animador.quitar(id);
            }
        }
        let bajo = self.puntero.map(|(x, y)| self.bajo(x, y)).unwrap_or_default();
        let apretado = self.apretado;
        for (i, p) in self.nodos.iter_mut().enumerate() {
            p.puntero = if !bajo.contains(&i) { 0 } else if apretado { 2 } else { 1 };
            // Una imagen animada corre con la caja que la lleva.
            if let Que::Imagen(ruta) = &p.que {
                p.caja.pelicula = r.pelicula(&Rc::from(ruta.as_str()));
            }
            self.animador.poner(p.id, p.rect, &p.caja, ahora_ms, r);
            self.animador.caras(p.id, [p.encima.as_ref(), p.apretado.as_ref()], r);
            self.animador.mostrar(p.id, usize::from(p.puntero));
        }
        self.animador.avanzar(ahora_ms);
        (ancho + mx, alto + my)
    }

    /// El nodo más hondo en `(x, y)` y todas sus madres.
    fn bajo(&self, x: i32, y: i32) -> Vec<usize> {
        let mut lista = Vec::new();
        let esta = |p: &Puesto| p.rect.contiene(x, y) && p.recorte.is_none_or(|r| r.contiene(x, y));
        // Los de relleno, sin clave, no tapan a los que se pulsan.
        let hondo = self.nodos.iter().rposition(|p| p.clave != 0 && esta(p)).or_else(|| self.nodos.iter().rposition(esta));
        if let Some(mut i) = hondo {
            lista.push(i);
            while i != 0 {
                i = self.nodos[i].madre;
                lista.push(i);
            }
        }
        lista
    }

    pub fn pintar(&mut self, l: &mut Lienzo<'_>, r: &mut Recursos) {
        for i in 0..self.nodos.len() {
            let p = &self.nodos[i];
            let Some((rect, caja)) = self.animador.caja(p.id) else { continue };
            let antes = p.recorte.map(|c| l.recortar(c.cruzar(&l.recorte())));
            pintar(l, rect, caja, r);
            let dentro = caja.dentro(caja.vista(rect));
            let parte = caja.opacidad.min(100) * 255 / 100;
            match &p.que {
                Que::Nada => {}
                Que::Texto(t) if p.giro == 0 => pintar_texto(l, rect, t, caja, r),
                Que::Texto(t) => girado(l, dentro, t, caja, p.giro, r, &mut self.giro),
                Que::Imagen(ruta) => {
                    let ruta: Rc<str> = Rc::from(ruta.as_str());
                    if !dentro.vacio()
                        && !dentro.cruzar(&l.recorte()).vacio()
                        && let Some((pixeles, w, h, x, y)) = r.imagen(&ruta, Modo::Contener, dentro, caja.escala)
                        && let Some(img) = Imagen::nueva(&pixeles, w as u32, h as u32, w as usize)
                    {
                        let radio = (caja.radio[0] - caja.relleno[0]).max(0);
                        l.imagen_redonda(x, y, radio, &img, parte);
                    }
                }
                Que::Pixeles(cuadro, w, h) => {
                    if let Some(img) = Imagen::nueva(&cuadro.pixeles, *w, *h, *w as usize)
                        && !dentro.vacio()
                        && img.ancho > 0
                        && img.alto > 0
                    {
                        let (a, b) = (i64::from(dentro.ancho), i64::from(dentro.alto));
                        let (iw, ih) = (i64::from(img.ancho), i64::from(img.alto));
                        let (dw, dh) = if a * ih <= b * iw { (a, ih * a / iw) } else { (iw * b / ih, b) };
                        let destino = Rect::nuevo(
                            dentro.x + (dentro.ancho - dw as i32) / 2,
                            dentro.y + (dentro.alto - dh as i32) / 2,
                            dw as i32,
                            dh as i32,
                        );
                        dibujo::imagenes::copiar(l, destino, &img, 0, parte, None);
                    }
                }
                Que::Progreso { milesimas, vertical } => {
                    llenado(l, dentro, *milesimas, *vertical, caja, r);
                }
                Que::Deslizador { milesimas, vertical } => {
                    deslizador(l, dentro, *milesimas, *vertical, caja, r);
                }
                Que::Circular { milesimas } => anillo(l, dentro, *milesimas, caja, r),
                Que::Grafica { valores, clase } => grafica(l, dentro, valores, *clase, caja, r),
            }
            if let Some(a) = antes {
                l.recortar(a);
            }
        }
    }

    /// La `clave` del nodo más hondo que la tenga en `(x, y)`.
    pub fn golpe(&self, x: i32, y: i32) -> Option<u64> {
        self.bajo(x, y).into_iter().map(|i| self.nodos[i].clave).find(|&c| c != 0)
    }

    pub fn rect_de(&self, clave: u64) -> Option<Rect> {
        self.nodos.iter().find(|p| p.clave == clave).map(|p| p.rect)
    }

    /// La forma de puntero que pide lo que tiene debajo.
    pub fn forma(&self) -> Option<Rc<str>> {
        let (x, y) = self.puntero?;
        self.bajo(x, y).into_iter().find_map(|i| self.animador.caja(self.nodos[i].id)?.1.puntero.clone())
    }

    /// Dónde está el puntero; `true` si algo se ve distinto y hay que repintar.
    pub fn puntero(&mut self, en: Option<(i32, i32)>, apretado: bool) -> bool {
        (self.puntero, self.apretado) = (en, apretado);
        let bajo = en.map(|(x, y)| self.bajo(x, y)).unwrap_or_default();
        let mut cambio = false;
        for (i, p) in self.nodos.iter_mut().enumerate() {
            let ahora = if !bajo.contains(&i) { 0 } else if apretado { 2 } else { 1 };
            if ahora == p.puntero {
                continue;
            }
            p.puntero = ahora;
            cambio |= self.animador.mostrar(p.id, usize::from(ahora));
        }
        cambio
    }

    /// Lleva transiciones y animaciones a `ahora_ms`; devuelve lo que cambió.
    pub fn avanzar(&mut self, ahora_ms: u64) -> Option<Rect> {
        self.animador.avanzar(ahora_ms).iter().copied().reduce(|a, b| a.unir(&b))
    }

    /// Si queda algo que avanzar: hace falta otro cuadro.
    pub fn en_marcha(&self) -> bool {
        self.animador.en_marcha()
    }
}

/// La parte llena de una barra de progreso, con `color`.
fn llenado(l: &mut Lienzo<'_>, r: Rect, milesimas: i32, vertical: bool, c: &Caja, rec: &mut Recursos) {
    let m = i64::from(milesimas.clamp(0, 1000));
    let lleno = if vertical {
        let alto = (i64::from(r.alto) * m / 1000) as i32;
        Rect::nuevo(r.x, r.abajo() - alto, r.ancho, alto)
    } else {
        Rect::nuevo(r.x, r.y, (i64::from(r.ancho) * m / 1000) as i32, r.alto)
    };
    if lleno.vacio() {
        return;
    }
    let forma = Forma::nueva(lleno, c.radio, c.radio_potencia);
    let parte = c.opacidad.min(100) * 255 / 100;
    rec.con_tinta(&c.color, r, c.giro, c.escala, |t| forma.llenar(l, t, parte));
}

fn deslizador(l: &mut Lienzo<'_>, r: Rect, milesimas: i32, vertical: bool, c: &Caja, rec: &mut Recursos) {
    let pomo = if vertical { r.ancho } else { r.alto };
    let canal = (pomo / 3).max(2);
    let pista = if vertical {
        Rect::nuevo(r.x + (r.ancho - canal) / 2, r.y, canal, r.alto)
    } else {
        Rect::nuevo(r.x, r.y + (r.alto - canal) / 2, r.ancho, canal)
    };
    let m = i64::from(milesimas.clamp(0, 1000));
    let parte = c.opacidad.min(100) * 255 / 100;
    let redonda = Forma::nueva(pista, [canal / 2; 4], CIRCULO);
    rec.con_tinta(&c.color, r, c.giro, c.escala, |t| redonda.llenar(l, t, parte / 4));
    let largo = i64::from((if vertical { r.alto } else { r.ancho }) - pomo).max(0);
    let avance = (largo * m / 1000) as i32;
    let (lleno, centro) = if vertical {
        let y = r.abajo() - pomo - avance;
        (Rect::nuevo(pista.x, y + pomo / 2, canal, r.abajo() - y - pomo / 2), Rect::nuevo(r.x, y, pomo, pomo))
    } else {
        (Rect::nuevo(r.x, pista.y, avance + pomo / 2, canal), Rect::nuevo(r.x + avance, r.y, pomo, pomo))
    };
    let lleno = Forma::nueva(lleno, [canal / 2; 4], CIRCULO);
    let bola = Forma::nueva(centro, [pomo / 2; 4], CIRCULO);
    rec.con_tinta(&c.color, r, c.giro, c.escala, |t| {
        lleno.llenar(l, t, parte);
        bola.llenar(l, t, parte);
    });
}

/// Un anillo que se llena desde arriba en el sentido del reloj.
fn anillo(l: &mut Lienzo<'_>, r: Rect, milesimas: i32, c: &Caja, rec: &mut Recursos) {
    let lado = r.ancho.min(r.alto).min(2048);
    if lado < 4 {
        return;
    }
    let (x0, y0) = (r.x + (r.ancho - lado) / 2, r.y + (r.alto - lado) / 2);
    let hasta = milesimas.clamp(0, 1000) * 65536 / 1000;
    let grosor = (lado / 6).max(2);
    // En medios píxeles respecto del centro.
    let (fuera, dentro) = (i64::from(lado), i64::from(lado - 2 * grosor));
    let parte = c.opacidad.min(100) * 255 / 100;
    rec.con_tinta(&c.color, r, c.giro, c.escala, |t| {
        for fila in 0..lado {
            for col in 0..lado {
                let (dx, dy) = (2 * col + 1 - lado, 2 * fila + 1 - lado);
                let d2 = i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy);
                // Un píxel de suavizado en cada orilla.
                let borde = |radio: i64| ((radio * radio - d2) * 255 / (4 * radio).max(1) + 128).clamp(0, 255);
                let cubre = (borde(fuera) - borde(dentro)).clamp(0, 255) as u32;
                if cubre == 0 {
                    continue;
                }
                let lleno = hasta >= 65536 || arcotangente(dx, -dy) < hasta;
                let (x, y) = (x0 + col, y0 + fila);
                let fuerza = if lleno { parte } else { parte / 4 };
                l.punto(x, y, t.en(x, y), cubre * fuerza / 255);
            }
        }
    });
}

fn grafica(l: &mut Lienzo<'_>, r: Rect, valores: &[i32], clase: ClaseGrafica, c: &Caja, rec: &mut Recursos) {
    if r.vacio() || valores.is_empty() {
        return;
    }
    let n = valores.len().min(4096);
    let valores = &valores[valores.len() - n..];
    let parte = c.opacidad.min(100) * 255 / 100;
    let alto = |v: i32| (i64::from(r.alto) * i64::from(v.clamp(0, 1000)) / 1000) as i32;
    let linea = (c.escala / 100).max(1);
    rec.con_tinta(&c.color, r, c.giro, c.escala, |t| {
        let mut llenar = |z: Rect, fuerza: u32| {
            let z = z.cruzar(&r).cruzar(&l.recorte());
            for y in z.y..z.abajo() {
                if let Some((x0, p)) = l.renglon(y, z.x, z.ancho) {
                    t.tramo(p, x0, y, fuerza);
                }
            }
        };
        if clase == ClaseGrafica::Barras {
            for (i, &v) in valores.iter().enumerate() {
                let a = (i64::from(r.ancho) * i as i64 / n as i64) as i32;
                let b = (i64::from(r.ancho) * (i as i64 + 1) / n as i64) as i32;
                let h = alto(v);
                llenar(Rect::nuevo(r.x + a, r.abajo() - h, (b - a - linea).max(1), h), parte);
            }
            return;
        }
        let mut antes = None;
        for x in 0..r.ancho {
            // Entre dos valores, en línea recta.
            let pos = if n > 1 { i64::from(x) * (n as i64 - 1) * 256 / i64::from((r.ancho - 1).max(1)) } else { 0 };
            let (i, f) = ((pos / 256) as usize, (pos % 256) as i32);
            let a = valores[i.min(n - 1)].clamp(0, 1000);
            let b = valores[(i + 1).min(n - 1)].clamp(0, 1000);
            let h = alto(a + (b - a) * f / 256).min(r.alto - linea).max(0);
            let y = r.abajo() - linea - h;
            let desde = antes.map_or(y, |p: i32| p.min(y));
            let hasta = antes.map_or(y, |p: i32| p.max(y));
            llenar(Rect::nuevo(r.x + x, desde, 1, hasta - desde + linea), parte);
            if clase == ClaseGrafica::Area {
                llenar(Rect::nuevo(r.x + x, hasta + linea, 1, r.abajo() - hasta - linea), parte * 2 / 5);
            }
            antes = Some(y);
        }
    });
}

/// El texto de la caja escrito aparte y puesto girado dentro de `r`.
fn girado(l: &mut Lienzo<'_>, r: Rect, texto: &str, c: &Caja, giro: u16, rec: &mut Recursos, aux: &mut Vec<u32>) {
    if r.vacio() || r.cruzar(&l.recorte()).vacio() {
        return;
    }
    let (w, h) = if giro == 180 { (r.ancho, r.alto) } else { (r.alto, r.ancho) };
    let (w, h) = (w.min(4096), h.min(1024));
    aux.clear();
    aux.resize((w * h) as usize, 0);
    let mut plana = c.clone();
    plana.borde = [0; 4];
    plana.relleno = [0; 4];
    plana.desplazar = (0, 0);
    plana.tamano_visto = 100;
    if let Some(mut m) = Lienzo::nuevo(aux, w as u32, h as u32, w as usize) {
        pintar_texto(&mut m, Rect::nuevo(0, 0, w, h), texto, &plana, rec);
    }
    let visto = r.cruzar(&l.recorte());
    for y in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        for (k, p) in p.iter_mut().enumerate() {
            let (x, y) = (x0 + k as i32 - r.x, y - r.y);
            let (u, v) = match giro {
                90 => (y, r.ancho - 1 - x),
                270 => (r.alto - 1 - y, x),
                _ => (r.ancho - 1 - x, r.alto - 1 - y),
            };
            if u >= 0 && v >= 0 && u < w && v < h {
                *p = dibujo::mezclar(*p, aux[(v * w + u) as usize], 255);
            }
        }
    }
}
