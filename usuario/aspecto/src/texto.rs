//! El texto de una caja: marcas, renglones, puntos suspensivos, sombra y
//! degradado. La memoria de trabajo se reusa de un cuadro a otro, y lo ya
//! compuesto y las máscaras se guardan: el mismo texto se resuelve una vez.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use dibujo::degradados::Tinta;
use dibujo::sombras::desenfocar_mascara;
use dibujo::{Lienzo, Rect};
use letras::{Letra, Pedido};

use crate::valores::{self, Adorno, Alinear};
use crate::{Caja, Recursos, atenuar};

/// Lo que más se escribe de una vez.
const LARGO: usize = 16 * 1024;
const PUNTOS: &str = "…";
/// Los textos compuestos que se guardan por generación, y lo más que mide cada uno.
const COMPUESTOS: usize = 256;
const LARGO_GUARDADO: usize = 2048;
/// Cuántos bytes de máscaras se guardan, y cuántas.
const MASCARAS: usize = 8 << 20;
const CUANTAS_MASCARAS: usize = 256;

#[derive(Clone, Copy, Default, PartialEq)]
struct Estilo {
    negrita: bool,
    cursiva: bool,
    subrayado: bool,
    tachado: bool,
    color: Option<u32>,
    /// En centésimas de píxel.
    tamano: Option<i32>,
}

/// Un tramo seguido del texto con un solo estilo.
#[derive(Clone, Copy)]
struct Trozo {
    ini: usize,
    fin: usize,
    estilo: Estilo,
    /// Termina el renglón.
    salto: bool,
    x: i32,
    ancho: i32,
}

#[derive(Clone, Copy, Default)]
struct Renglon {
    desde: usize,
    hasta: usize,
    ancho: i32,
    alto: i32,
    subida: i32,
    /// Lleva puntos suspensivos en esta columna.
    puntos: Option<i32>,
}

/// Un texto ya repartido en renglones, con todo de lo que depende.
struct Compuesto {
    texto: Box<str>,
    letra: Rc<RefCell<Letra>>,
    pedido: Rc<Pedido>,
    medidas: Medidas,
    piezas: Vec<Trozo>,
    renglones: Vec<Renglon>,
}

#[derive(Clone, Copy, PartialEq)]
struct Medidas {
    ancho: i32,
    alto: i32,
    escala: i32,
    renglones: u32,
    separacion: i32,
    ajustar: bool,
    marcas: bool,
}

/// La máscara de un tramo, desenfocada o no.
struct Mascara {
    letra: Rc<RefCell<Letra>>,
    texto: Box<str>,
    margen: i32,
    ancho: i32,
    alto: i32,
    radio: usize,
    pixeles: Rc<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Taller {
    trozos: Vec<Trozo>,
    piezas: Vec<Trozo>,
    renglones: Vec<Renglon>,
    pixeles: Vec<u32>,
    aux: Vec<u8>,
    variantes: Vec<(Pedido, Rc<RefCell<Letra>>)>,
    compuestos: BTreeMap<u64, Rc<Compuesto>>,
    viejos: BTreeMap<u64, Rc<Compuesto>>,
    /// La usada hace más, primero.
    mascaras: Vec<Mascara>,
    bytes: usize,
}

impl Taller {
    /// Suelta lo guardado: cambiaron las letras o la configuración.
    pub(crate) fn olvidar(&mut self) {
        self.variantes.clear();
        self.compuestos.clear();
        self.viejos.clear();
        self.mascaras.clear();
        self.bytes = 0;
    }

    /// La máscara de `texto` con `margen` alrededor, desenfocada `radio`.
    fn mascara(
        &mut self,
        letra: &Rc<RefCell<Letra>>,
        fuente: &mut Letra,
        texto: &str,
        (margen, ancho, alto): (i32, i32, i32),
        radio: usize,
    ) -> Rc<Vec<u8>> {
        let ya = self.mascaras.iter().rposition(|m| {
            (m.margen, m.ancho, m.alto, m.radio) == (margen, ancho, alto, radio) && Rc::ptr_eq(&m.letra, letra) && *m.texto == *texto
        });
        if let Some(k) = ya {
            let m = self.mascaras.remove(k);
            let pixeles = m.pixeles.clone();
            self.mascaras.push(m);
            return pixeles;
        }
        let pixeles = if radio == 0 {
            self.pixeles.clear();
            self.pixeles.resize((ancho * alto) as usize, 0);
            if let Some(mut m) = Lienzo::nuevo(&mut self.pixeles, ancho as u32, alto as u32, ancho as usize) {
                let base = margen + fuente.subida();
                fuente.dibujar(&mut m, margen, base, texto, 0xffff_ffff);
            }
            self.pixeles.iter().map(|p| (p >> 24) as u8).collect()
        } else {
            let mut m = self.mascara(letra, fuente, texto, (margen, ancho, alto), 0).to_vec();
            desenfocar_mascara(&mut m, ancho as usize, radio, &mut self.aux);
            m
        };
        let pixeles = Rc::new(pixeles);
        self.bytes += pixeles.len();
        while !self.mascaras.is_empty() && (self.bytes > MASCARAS || self.mascaras.len() >= CUANTAS_MASCARAS) {
            self.bytes -= self.mascaras.remove(0).pixeles.len();
        }
        self.mascaras.push(Mascara { letra: letra.clone(), texto: texto.into(), margen, ancho, alto, radio, pixeles: pixeles.clone() });
        pixeles
    }
}

/// Con qué número se busca un texto compuesto.
fn resumen(texto: &str, letra: &Rc<RefCell<Letra>>, m: &Medidas) -> u64 {
    let numeros = [m.ancho, m.alto, m.escala, m.renglones as i32, m.separacion, i32::from(m.ajustar) * 2 + i32::from(m.marcas)];
    let de_texto = texto.bytes().fold(0xcbf2_9ce4_8422_2325u64, |f, b| (f ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let de_letra = (de_texto ^ Rc::as_ptr(letra) as usize as u64).wrapping_mul(0x100_0000_01b3);
    numeros.iter().fold(de_letra, |f, n| (f ^ u64::from(*n as u32)).wrapping_mul(0x100_0000_01b3))
}

/// Lo que dice una marca como `<b>` o `</color>`.
fn marca(dentro: &str, estilos: &mut [Estilo; 8], n: &mut usize, escala: i32) -> bool {
    let (cierra, nombre) = match dentro.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, dentro),
    };
    let (nombre, valor) = match nombre.split_once('=') {
        Some((a, b)) => (a, Some(b)),
        None => (nombre, None),
    };
    if cierra {
        if valor.is_some() || !matches!(nombre, "b" | "i" | "u" | "s" | "color" | "tamano") {
            return false;
        }
        *n = n.saturating_sub(1);
        return true;
    }
    let mut e = estilos[*n];
    match (nombre, valor) {
        ("b", None) => e.negrita = true,
        ("i", None) => e.cursiva = true,
        ("u", None) => e.subrayado = true,
        ("s", None) => e.tachado = true,
        ("color", Some(v)) => match valores::color(v) {
            Ok(c) => e.color = Some(c),
            Err(_) => return false,
        },
        ("tamano", Some(v)) => match valores::centesimas(v) {
            Ok(t) => e.tamano = Some((t.clamp(100, 50_000) * i64::from(escala) / 100) as i32),
            Err(_) => return false,
        },
        _ => return false,
    }
    *n = (*n + 1).min(estilos.len() - 1);
    estilos[*n] = e;
    true
}

/// El texto en tramos de un estilo, sin las marcas.
fn partir(texto: &str, c: &Caja, trozos: &mut Vec<Trozo>) {
    trozos.clear();
    let mut estilos = [Estilo::default(); 8];
    let mut n = 0;
    let mut ini = 0;
    let bytes = texto.as_bytes();
    let mut i = 0;
    let mut poner = |ini: usize, fin: usize, estilo: Estilo, salto: bool| {
        if fin > ini || salto {
            trozos.push(Trozo { ini, fin, estilo, salto, x: 0, ancho: 0 });
        }
    };
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                poner(ini, i, estilos[n], true);
                i += 1;
                ini = i;
            }
            b'<' if c.marcas => {
                let antes = estilos[n];
                let cierre = bytes[i + 1..].iter().take(32).position(|&b| b == b'>');
                match cierre {
                    Some(k) if marca(&texto[i + 1..i + 1 + k], &mut estilos, &mut n, c.escala) => {
                        poner(ini, i, antes, false);
                        i += k + 2;
                        ini = i;
                    }
                    _ => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    poner(ini, bytes.len(), estilos[n], false);
}

fn letra(c: &Caja, e: &Estilo, recursos: &mut Recursos, variantes: &mut Vec<(Pedido, Rc<RefCell<Letra>>)>) -> Rc<RefCell<Letra>> {
    if !e.negrita && !e.cursiva && e.tamano.is_none() {
        return match &c.letra_hecha {
            Some(l) => l.clone(),
            None => recursos.letra(&c.letra),
        };
    }
    let base = &c.letra;
    let peso = if e.negrita { base.peso.max(700) } else { base.peso };
    let (cursiva, tamano) = (base.cursiva || e.cursiva, e.tamano.unwrap_or(base.tamano));
    // Las variantes se arman una vez y se guardan: nada se reserva al repetirlas.
    let hecha = variantes.iter().find(|(p, _)| {
        p.tamano == tamano
            && p.peso == peso
            && p.cursiva == cursiva
            && p.espaciado == base.espaciado
            && p.ligaduras == base.ligaduras
            && p.familias == base.familias
            && p.rasgos == base.rasgos
    });
    if let Some((_, l)) = hecha {
        return l.clone();
    }
    if variantes.len() >= 32 {
        variantes.remove(0);
    }
    let p = Pedido { tamano, peso, cursiva, ..Pedido::clone(base) };
    let l = recursos.letra(&p);
    variantes.push((p, l.clone()));
    l
}

/// Cuántos bytes de `t` caben en `ancho`, y lo que miden.
fn caben(letra: &mut Letra, t: &str, ancho: i32) -> (usize, i32) {
    let (mut bajo, mut alto) = (0, t.len());
    let mut mide = 0;
    while bajo < alto {
        let mut medio = (bajo + alto).div_ceil(2);
        while !t.is_char_boundary(medio) {
            medio += 1;
        }
        let w = letra.medir(&t[..medio]);
        if w <= ancho {
            (bajo, mide) = (medio, w);
        } else {
            alto = medio - 1;
            while !t.is_char_boundary(alto) {
                alto -= 1;
            }
        }
    }
    (bajo, mide)
}

/// El texto repartido en renglones dentro de `ancho`×`alto`.
fn componer(texto: &str, c: &Caja, ancho: i32, alto: i32, recursos: &mut Recursos, t: &mut Taller) -> Rc<Compuesto> {
    let base = letra(c, &Estilo::default(), recursos, &mut t.variantes);
    let medidas = Medidas {
        ancho,
        alto,
        escala: c.escala,
        renglones: c.renglones,
        separacion: c.separacion_renglones,
        ajustar: c.ajustar,
        marcas: c.marcas,
    };
    let clave = resumen(texto, &base, &medidas);
    let igual = |m: &&Rc<Compuesto>| {
        m.medidas == medidas
            && Rc::ptr_eq(&m.letra, &base)
            && m.pedido == c.letra
            && *m.texto == *texto
    };
    if let Some(m) = t.compuestos.get(&clave).filter(igual) {
        return m.clone();
    }
    let hecho = match t.viejos.get(&clave).filter(igual).cloned() {
        Some(m) => m,
        None => {
            repartir(texto, c, ancho, alto, &base, recursos, t);
            Rc::new(Compuesto {
                texto: texto.into(),
                letra: base,
                pedido: c.letra.clone(),
                medidas,
                piezas: t.piezas.clone(),
                renglones: t.renglones.clone(),
            })
        }
    };
    if texto.len() <= LARGO_GUARDADO {
        if t.compuestos.len() >= COMPUESTOS {
            t.viejos = core::mem::take(&mut t.compuestos);
        }
        t.compuestos.insert(clave, hecho.clone());
    }
    hecho
}

/// Deja en `t` las piezas y los renglones del texto.
fn repartir(texto: &str, c: &Caja, ancho: i32, alto: i32, base: &RefCell<Letra>, recursos: &mut Recursos, t: &mut Taller) {
    partir(texto, c, &mut t.trozos);
    t.piezas.clear();
    t.renglones.clear();
    let maximo = if c.renglones == 0 { 256 } else { c.renglones.min(256) as usize };
    // Se miden una vez: la base puede ser la misma letra que se está usando.
    let (alto_base, subida_base) = {
        let l = base.borrow();
        (l.alto(), l.subida())
    };
    let nuevo =
        |desde: usize| Renglon { desde, hasta: desde, ancho: 0, alto: alto_base, subida: subida_base, puntos: None };
    let mut r = nuevo(0);
    let mut sobra = false;
    'todo: for k in 0..t.trozos.len() {
        let trozo = t.trozos[k];
        let fuente = letra(c, &trozo.estilo, recursos, &mut t.variantes);
        let mut fuente = fuente.borrow_mut();
        let mut ini = trozo.ini;
        while ini < trozo.fin {
            let resto = &texto[ini..trozo.fin];
            // Por palabras si se ajusta; si no, de una vez.
            let mut fin = match resto.find(' ') {
                Some(e) if c.ajustar => ini + e + 1,
                _ => trozo.fin,
            };
            let palabra = &texto[ini..fin];
            let mut w = fuente.medir(palabra);
            if c.ajustar && r.ancho > 0 && r.ancho + fuente.medir(palabra.trim_end()) > ancho {
                t.renglones.push(r);
                if t.renglones.len() >= maximo {
                    sobra = true;
                    break 'todo;
                }
                r = nuevo(t.piezas.len());
            }
            // Una palabra más larga que el renglón se parte.
            if c.ajustar && r.ancho == 0 && fuente.medir(palabra.trim_end()) > ancho {
                let (bytes, mide) = caben(&mut fuente, palabra, ancho);
                if bytes > 0 {
                    fin = ini + bytes;
                    w = mide;
                }
            }
            t.piezas.push(Trozo { ini, fin, x: r.ancho, ancho: w, ..trozo });
            r.hasta = t.piezas.len();
            r.ancho = r.ancho.saturating_add(w);
            r.alto = r.alto.max(fuente.alto());
            r.subida = r.subida.max(fuente.subida());
            ini = fin;
        }
        if trozo.salto {
            t.renglones.push(r);
            if t.renglones.len() >= maximo {
                sobra = k + 1 < t.trozos.len();
                break;
            }
            r = nuevo(t.piezas.len());
        }
    }
    if !sobra && t.renglones.len() < maximo {
        t.renglones.push(r);
    }
    // Los que no caben de alto se van; el primero queda siempre.
    let mut van = 0;
    let mut suma = 0;
    for r in &t.renglones {
        suma += r.alto + if van > 0 { c.separacion_renglones } else { 0 };
        if van > 0 && suma > alto {
            break;
        }
        van += 1;
    }
    sobra |= van < t.renglones.len();
    t.renglones.truncate(van);
    let ultimo = t.renglones.len().saturating_sub(1);
    for n in 0..t.renglones.len() {
        let mut r = t.renglones[n];
        // El espacio donde se partió no ocupa: no pide puntos suspensivos.
        while c.ajustar && r.ancho > ancho && r.hasta > r.desde {
            let p = t.piezas[r.hasta - 1];
            let visto = texto[p.ini..p.fin].trim_end_matches(' ');
            if visto.len() == p.fin - p.ini {
                break;
            }
            let mide = letra(c, &p.estilo, recursos, &mut t.variantes).borrow_mut().medir(visto);
            r.ancho = p.x + mide;
            if visto.is_empty() {
                r.hasta -= 1;
            } else {
                t.piezas[r.hasta - 1] = Trozo { fin: p.ini + visto.len(), ancho: mide, ..p };
            }
        }
        t.renglones[n] = r;
        if r.ancho <= ancho && !(sobra && n == ultimo) {
            continue;
        }
        let estilo = t.piezas.get(r.hasta.wrapping_sub(1)).map_or(Estilo::default(), |p| p.estilo);
        let puntos = letra(c, &estilo, recursos, &mut t.variantes).borrow_mut().medir(PUNTOS);
        let hueco = ancho - puntos;
        let mut fin_x = 0;
        let mut hasta = r.desde;
        for i in r.desde..r.hasta {
            let p = t.piezas[i];
            if p.x + p.ancho <= hueco {
                (fin_x, hasta) = (p.x + p.ancho, i + 1);
                continue;
            }
            let fuente = letra(c, &p.estilo, recursos, &mut t.variantes);
            let (bytes, w) = caben(&mut fuente.borrow_mut(), &texto[p.ini..p.fin], hueco - p.x);
            if bytes > 0 {
                t.piezas[i] = Trozo { fin: p.ini + bytes, ancho: w, ..p };
                (fin_x, hasta) = (p.x + w, i + 1);
            }
            break;
        }
        // Sin sitio ni para los puntos, no se pone nada.
        let r = &mut t.renglones[n];
        r.hasta = hasta;
        r.puntos = (hueco >= 0).then_some(fin_x);
        r.ancho = if hueco >= 0 { fin_x + puntos } else { 0 };
    }
}

fn alto_de(t: &Compuesto, c: &Caja) -> i32 {
    t.renglones.iter().map(|r| r.alto).sum::<i32>() + c.separacion_renglones * (t.renglones.len() as i32 - 1).max(0)
}

fn acotado(texto: &str) -> &str {
    let mut n = texto.len().min(LARGO);
    while !texto.is_char_boundary(n) {
        n -= 1;
    }
    &texto[..n]
}

/// Lo que mide el texto, sin borde ni relleno (eso lo suma `Caja::medida`).
pub fn medir_texto(texto: &str, c: &Caja, recursos: &mut Recursos) -> (i32, i32) {
    let texto = acotado(texto);
    let lados = c.borde[1] + c.borde[3] + c.relleno[1] + c.relleno[3];
    let ancho = c.ancho.or(c.ancho_maximo).map_or(i32::MAX / 2, |a| (a - lados).max(0));
    let mut t = core::mem::take(&mut recursos.texto);
    let hecho = componer(texto, c, ancho, i32::MAX / 2, recursos, &mut t);
    recursos.texto = t;
    (hecho.renglones.iter().map(|r| r.ancho).max().unwrap_or(0), alto_de(&hecho, c))
}

/// Escribe `texto` dentro del borde y el relleno de `c` puesta en `r`.
pub fn pintar_texto(l: &mut Lienzo<'_>, r: Rect, texto: &str, c: &Caja, recursos: &mut Recursos) {
    let texto = acotado(texto);
    let r = c.vista(r);
    let mut dentro = c.dentro(r);
    let parte = c.opacidad.min(100) * 255 / 100;
    if !texto.is_empty() && (dentro.alto <= 0 || dentro.ancho <= 0 || c.relleno[0] + c.relleno[2] > 0) {
        let alto = match &c.letra_hecha {
            Some(l) => l.borrow().alto(),
            None => recursos.letra(&c.letra).borrow().alto(),
        };
        dentro = crate::arbol::ceder(c, r, dentro, (alto, alto));
    }
    if texto.is_empty() || dentro.ancho <= 0 || dentro.alto <= 0 || parte == 0 || r.cruzar(&l.recorte()).vacio() {
        return;
    }
    recursos.atender(c);
    let mut t = core::mem::take(&mut recursos.texto);
    let hecho = componer(texto, c, dentro.ancho, dentro.alto, recursos, &mut t);
    let antes = l.recortar(r.cruzar(&l.recorte()));
    let mut y = dentro.y + (dentro.alto - alto_de(&hecho, c)) / 2;
    for renglon in &hecho.renglones {
        let x = dentro.x
            + match c.alinear {
                Alinear::Izquierda => 0,
                Alinear::Centro => (dentro.ancho - renglon.ancho) / 2,
                Alinear::Derecha => dentro.ancho - renglon.ancho,
            };
        let base = y + renglon.subida;
        let mut estilo = Estilo::default();
        for p in &hecho.piezas[renglon.desde..renglon.hasta] {
            estilo = p.estilo;
            let donde = Donde { x: x + p.x, base, ancho: p.ancho, caja: dentro, parte };
            escribir(l, &texto[p.ini..p.fin], c, &p.estilo, donde, recursos, &mut t);
        }
        if let Some(columna) = renglon.puntos {
            let ancho = letra(c, &estilo, recursos, &mut t.variantes).borrow_mut().medir(PUNTOS);
            let donde = Donde { x: x + columna, base, ancho, caja: dentro, parte };
            escribir(l, PUNTOS, c, &estilo, donde, recursos, &mut t);
        }
        y += renglon.alto + c.separacion_renglones;
    }
    l.recortar(antes);
    recursos.texto = t;
}

#[derive(Clone, Copy)]
struct Donde {
    x: i32,
    base: i32,
    ancho: i32,
    /// En la que se reparte un degradado.
    caja: Rect,
    parte: u32,
}

/// Un tramo: su sombra, sus letras y sus líneas.
fn escribir(
    l: &mut Lienzo<'_>,
    texto: &str,
    c: &Caja,
    e: &Estilo,
    d: Donde,
    recursos: &mut Recursos,
    t: &mut Taller,
) {
    let suya = letra(c, e, recursos, &mut t.variantes);
    let mut fuente = suya.borrow_mut();
    let (alto, subida) = (fuente.alto(), fuente.subida());
    let lisa = e.color.or_else(|| c.color.lisa()).map(|k| c.filtro.map_or(k, |f| f.color(k)));
    let sombras = c.texto_sombra.lista();
    // La máscara del tramo hace falta para su sombra y para el degradado.
    let margen = 4 + sombras.iter().map(|s| s.geometria.desenfoque).max().unwrap_or(0).clamp(0, 64);
    let (mw, mh) = (d.ancho.clamp(0, 8192) + 2 * margen, alto.clamp(0, 1024) + 2 * margen);
    let hoja = (margen, mw, mh);
    let (mx, my) = (d.x - margen, d.base - subida - margen);
    for capa in sombras.iter().rev() {
        let g = capa.geometria;
        let color = atenuar(capa.color, d.parte * capa.peso / 256);
        if color >> 24 == 0 || Rect::nuevo(mx + g.x, my + g.y, mw, mh).cruzar(&l.recorte()).vacio() {
            continue;
        }
        let sombra = t.mascara(&suya, &mut fuente, texto, hoja, g.desenfoque.clamp(0, 64) as usize);
        l.mascara(mx + g.x, my + g.y, &sombra, mw as usize, &Tinta::Color(color), 255);
    }
    match lisa {
        Some(color) => {
            fuente.dibujar(l, d.x, d.base, texto, atenuar(color, d.parte));
        }
        None => {
            let mascara = t.mascara(&suya, &mut fuente, texto, hoja, 0);
            recursos.con_tinta(&c.color, d.caja, c.giro, c.escala, |tinta| l.mascara(mx, my, &mascara, mw as usize, tinta, d.parte));
        }
    }
    let subraya = e.subrayado || c.letra_adorno == Adorno::Subrayado;
    let tacha = e.tachado || c.letra_adorno == Adorno::Tachado;
    if subraya || tacha {
        let mut color = c.color_subrayado.or(lisa).unwrap_or(0);
        if c.color_subrayado.or(lisa).is_none() {
            recursos.con_tinta(&c.color, d.caja, c.giro, c.escala, |tinta| color = tinta.en(d.x, d.base));
        }
        let color = atenuar(color, d.parte);
        if subraya {
            l.llenar(Rect::nuevo(d.x, d.base + c.grosor_adorno, d.ancho, c.grosor_adorno), color);
        }
        if tacha {
            l.llenar(Rect::nuevo(d.x, d.base - subida / 3, d.ancho, c.grosor_adorno), color);
        }
    }
}
