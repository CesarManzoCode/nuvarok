//! Los controles propios: botón, barra de desplazamiento, lista, campo de
//! texto, menú contextual, diálogo y los rótulos, casillas y medidores. Todos
//! con ratón y con teclado, y con el aspecto de su sección.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, Suceso};
use nv::tiempo::{Duracion, Instante};
use biblioteca as nv;

use crate::base::{App, Escena, Pieza};
use crate::estilos::{Control, Estado};

pub const IZQUIERDO: u32 = 1 << 0;
pub const DERECHO: u32 = 1 << 1;
pub const MEDIO: u32 = 1 << 2;
/// La tecla de menú del teclado.
const TECLA_MENU: u16 = 0x65;
const F10: u16 = 0x43;

pub fn pide_menu(t: &Tecla) -> bool {
    t.codigo == TECLA_MENU || (t.mayus && t.codigo == F10)
}

/// Posición del puntero y botones de un suceso del ratón.
#[derive(Clone, Copy)]
pub struct Raton {
    pub x: i32,
    pub y: i32,
    pub botones: u32,
    pub cambiados: u32,
}

impl Raton {
    pub fn de(s: &Suceso) -> Option<Raton> {
        match *s {
            Suceso::Raton { x, y, botones, cambiados } => Some(Raton { x, y, botones, cambiados }),
            _ => None,
        }
    }

    pub fn pulsado(&self, boton: u32) -> bool {
        self.botones & self.cambiados & boton != 0
    }

    pub fn en(&self, r: Rect) -> bool {
        r.contiene(self.x, self.y)
    }
}

/// Un botón de cualquier clase (`Boton`, `Pestana`, `Casilla`).
pub fn boton_de(escena: &mut Escena, r: Rect, texto: &str, control: Control, estados: &[Estado]) {
    if r.vacio() {
        return;
    }
    let estilo = escena.estilo_en(control, r, estados);
    escena.caja(r, &estilo);
    // El texto empieza medio carácter adentro, haya borde o no.
    let hueco = r.encoger((escena.em() / 2 - estilo.caja.borde[3]).max(0));
    let estilos = escena.estilos.clone();
    escena.letrero(hueco, estilos.rotulo(texto), &estilo);
}

pub fn boton(escena: &mut Escena, r: Rect, texto: &str, marcado: bool) {
    let estados: &[Estado] = if marcado { &[Estado::Elegido] } else { &[] };
    boton_de(escena, r, texto, Control::Boton, estados);
}

/// El alto de un botón (`[boton] alto`).
pub fn alto_boton(escena: &Escena) -> i32 {
    let c = escena.estilo(Control::Boton, &[]);
    c.caja.alto.filter(|a| *a > 0).unwrap_or_else(|| escena.px(24).max(escena.celda() + escena.px(8)))
}

/// Lo que mide de ancho un botón con ese texto.
pub fn ancho_boton(escena: &Escena, texto: &str) -> i32 {
    let e = escena.estilo(Control::Boton, &[]);
    let lados = e.caja.relleno[1] + e.caja.relleno[3];
    e.caja.ancho.filter(|a| *a > 0).unwrap_or_else(|| escena.medir(&escena.estilos.rotulo(texto)) + 2 * escena.em() + lados)
}

/// Una fila de botones desde `y` que pasa al renglón siguiente si no caben.
/// Devuelve cada rectángulo y dónde termina. Sin botones no ocupa nada.
pub fn botonera_en<T: AsRef<str>>(escena: &Escena, textos: &[T], y: i32) -> (Vec<Rect>, i32) {
    let mut lista = Vec::new();
    if textos.is_empty() {
        return (lista, y);
    }
    let (em, alto) = (escena.em(), alto_boton(escena));
    let margen = escena.estilo(Control::Boton, &[]).caja.margen;
    let entre = if margen == [0; 4] { em / 2 } else { margen[1] + margen[3] };
    let (mut x, mut y) = (em / 2, y + em / 2);
    for t in textos {
        let ancho = ancho_boton(escena, t.as_ref());
        if x + ancho > escena.ancho && x > em / 2 {
            (x, y) = (em / 2, y + alto + em / 2);
        }
        lista.push(Rect::nuevo(x, y, ancho, alto));
        x += ancho + entre;
    }
    (lista, y + alto + em / 2)
}

/// Lo mismo desde arriba de la ventana.
pub fn botonera<T: AsRef<str>>(escena: &Escena, textos: &[T]) -> (Vec<Rect>, i32) {
    botonera_en(escena, textos, 0)
}

/// Los botones de un programa, ya con su orden, sus textos y su atajo.
#[derive(Default)]
pub struct Botones(Vec<(&'static str, String, String)>);

impl Botones {
    /// De `fabrica` (acción, texto), lo que `botones` deje y en su orden.
    pub fn nuevos(app: &App, fabrica: &[(&'static str, &'static str)], atajos: &[(&str, &str)]) -> Botones {
        Botones(app.botones(fabrica).into_iter().map(|(a, t)| (a, t, app.tecla_de(a, atajos))).collect())
    }

    pub fn largo(&self) -> usize {
        self.0.len()
    }

    /// La acción del botón `i`; vacía si no hay tantos.
    pub fn accion(&self, i: usize) -> &'static str {
        self.0.get(i).map_or("", |b| b.0)
    }

    /// Lo que ocupan a lo alto.
    pub fn alto(&self, escena: &Escena) -> i32 {
        self.sitios(escena, 0).last().map_or(0, |s| s.0.abajo() + escena.em() / 2)
    }

    /// Cada botón desde `y`, con su acción.
    pub fn sitios(&self, escena: &Escena, y: i32) -> Vec<(Rect, &'static str)> {
        let textos: Vec<&str> = self.0.iter().map(|b| b.1.as_str()).collect();
        botonera_en(escena, &textos, y).0.into_iter().zip(&self.0).map(|(r, b)| (r, b.0)).collect()
    }

    /// Los dibuja en `area`; sin área no se ven.
    pub fn dibujar(&self, escena: &mut Escena, area: Rect, marcado: impl Fn(&str) -> bool) {
        if area.vacio() {
            return;
        }
        for ((r, accion), (_, texto, atajo)) in self.sitios(escena, area.y).into_iter().zip(&self.0) {
            boton(escena, r, texto, marcado(accion));
            escena.explicar(r, atajo);
        }
    }

    /// La acción del botón que está en el puntero.
    pub fn en(&self, escena: &Escena, area: Rect, m: Raton) -> Option<&'static str> {
        if area.vacio() {
            return None;
        }
        self.sitios(escena, area.y).into_iter().find(|s| m.en(s.0)).map(|s| s.1)
    }
}

/// Columnas de una lista: `(id, título, ancho en caracteres)`; 0 = lo que quede.
pub type Columna = (&'static str, &'static str, i32);

/// El sitio de cada columna dentro de `r`, con un carácter de aire entre ellas.
pub fn repartir_columnas(r: Rect, em: i32, columnas: &[Columna]) -> Vec<(&'static str, Rect)> {
    let libres = columnas.iter().filter(|c| c.2 == 0).count().max(1) as i32;
    let fijo: i32 = columnas.iter().map(|c| c.2 * em).sum();
    let libre = ((r.ancho - em / 2 - fijo) / libres).max(10 * em);
    let mut x = r.x + em / 2;
    columnas
        .iter()
        .map(|c| {
            let ancho = if c.2 == 0 { libre } else { c.2 * em };
            let caja = Rect::nuevo(x, r.y, (ancho - em).min(r.derecha() - x).max(0), r.alto);
            x += ancho;
            (c.0, caja)
        })
        .collect()
}

/// Los rótulos de las columnas, sobre su fondo.
pub fn encabezados(escena: &mut Escena, r: Rect, columnas: &[Columna]) {
    if r.vacio() {
        return;
    }
    let e = escena.estilo(Control::Encabezado, &[]);
    escena.caja(r, &e);
    let estilos = escena.estilos.clone();
    for ((_, caja), c) in repartir_columnas(r, escena.em(), columnas).into_iter().zip(columnas) {
        escena.letrero(caja, estilos.rotulo(c.1), &e);
    }
}

/// Lo de fondo se apaga y encima va la caja de un formulario.
pub fn modal(escena: &mut Escena, caja: Rect) {
    escena.fondo(todo(escena), 0x8000_0000);
    let estilo = escena.estilo(Control::Dialogo, &[]);
    escena.caja(caja, &estilo);
}

/// Alto de un renglón de formulario: cabe un campo o un botón.
pub fn alto_forma(escena: &Escena) -> i32 {
    alto_boton(escena) + escena.px(2)
}

/// La ventana entera, para repartirla en partes.
pub fn todo(escena: &Escena) -> Rect {
    Rect::nuevo(0, 0, escena.ancho, escena.alto)
}

/// Reparte `area` en vertical entre las partes, en su orden: `alto` dice lo que
/// mide cada una, y 0 es «lo que quede».
pub fn repartir(partes: &[&'static str], area: Rect, alto: impl Fn(&str) -> i32) -> Vec<(&'static str, Rect)> {
    let altos: Vec<i32> = partes.iter().map(|p| alto(p).max(0)).collect();
    let libres = altos.iter().filter(|a| **a == 0).count().max(1) as i32;
    let libre = (area.alto - altos.iter().sum::<i32>()).max(0) / libres;
    let mut y = area.y;
    partes
        .iter()
        .zip(altos)
        .map(|(p, a)| {
            let a = if a == 0 { libre } else { a };
            let r = Rect::nuevo(area.x, y, area.ancho, a);
            y += a;
            (*p, r)
        })
        .collect()
}

/// El sitio de una parte; vacío si no se ve.
pub fn parte(lista: &[(&'static str, Rect)], cual: &str) -> Rect {
    lista.iter().find(|p| p.0 == cual).map_or_else(Rect::default, |p| p.1)
}

/// El rótulo de una columna o de un grupo.
pub fn encabezado(escena: &mut Escena, r: Rect, texto: &str) {
    if r.vacio() {
        return;
    }
    let e = escena.estilo(Control::Encabezado, &[]);
    escena.caja(r, &e);
    escena.letrero(r, texto, &e);
}

/// El renglón de estado; `color` cuando dice algo que no es lo de siempre.
pub fn barra_estado(escena: &mut Escena, r: Rect, texto: impl Into<String>, color: Option<u32>) {
    if r.vacio() {
        return;
    }
    let e = escena.estilo(Control::BarraEstado, &[]);
    escena.caja(r, &e);
    match color {
        Some(c) => escena.texto(e.caja.dentro(r), texto, c),
        None => escena.letrero(r, texto, &e),
    }
}

/// Una raya entre dos partes; de fábrica no se ve ninguna.
pub fn separador(escena: &mut Escena, r: Rect) {
    let e = escena.estilo(Control::Separador, &[]);
    if let Some(grueso) = e.caja.alto.filter(|a| *a > 0) {
        escena.fondo(Rect::nuevo(r.x, r.y, r.ancho, grueso), e.color);
    }
}

/// Una barra de avance o de ocupación, en milésimas.
pub fn medidor(escena: &mut Escena, r: Rect, milesimas: i64) {
    if r.vacio() {
        return;
    }
    let e = escena.estilo(Control::Medidor, &[]);
    escena.caja(r, &e);
    let parte = (i64::from(r.ancho) * milesimas.clamp(0, 1000) / 1000) as i32;
    let radio = e.caja.radio[0];
    escena.poner(Rect::nuevo(r.x, r.y, parte, r.alto), Pieza::Redondo { radio, color: e.color });
}

/// Una casilla con su marca.
pub fn casilla(escena: &mut Escena, r: Rect, marcada: bool, foco: bool) {
    let texto = if marcada { "[x]" } else { "[ ]" };
    let estados: &[Estado] = match (foco, marcada) {
        (true, _) => &[Estado::Foco, Estado::Elegido],
        (false, true) => &[Estado::Elegido],
        _ => &[],
    };
    boton_de(escena, r, texto, Control::Casilla, estados);
}

/// Barra de desplazamiento vertical.
#[derive(Default)]
pub struct Barra {
    arrastrando: bool,
}

pub fn ancho_barra(e: i32) -> i32 {
    10 * e
}

/// El ancho de la barra de desplazamiento (`[desplazamiento] ancho`).
pub fn ancho_desplazamiento(escena: &Escena) -> i32 {
    escena.estilo(Control::Desplazamiento, &[]).caja.ancho.unwrap_or_else(|| escena.px(10))
}

impl Barra {
    pub fn dibujar(&self, escena: &mut Escena, r: Rect, primero: usize, visibles: usize, total: usize) {
        if r.vacio() {
            return;
        }
        let estados: &[Estado] = if self.arrastrando { &[Estado::Apretado, Estado::Elegido] } else { &[] };
        let e = escena.estilo_en(Control::Desplazamiento, r, estados);
        match e.sencilla {
            Some(s) if s.borde == 0 => escena.fondo(r, s.fondo),
            _ => escena.caja(r, &e),
        }
        if total <= visibles {
            return;
        }
        let alto = ((r.alto as i64 * visibles as i64 / total as i64) as i32).max(escena.px(12)).min(r.alto);
        let y = r.y + (i64::from(r.alto - alto) * primero as i64 / (total - visibles) as i64) as i32;
        let radio = e.caja.radio[0];
        escena.poner(Rect::nuevo(r.x + 2, y, r.ancho - 4, alto), Pieza::Redondo { radio, color: e.color });
    }

    /// El primer renglón nuevo si el ratón movió la barra.
    pub fn raton(&mut self, r: Rect, m: Raton, visibles: usize, total: usize) -> Option<usize> {
        if m.botones & IZQUIERDO == 0 {
            self.arrastrando = false;
            return None;
        }
        if m.pulsado(IZQUIERDO) && m.en(r) {
            self.arrastrando = true;
        }
        if !self.arrastrando || total <= visibles {
            return None;
        }
        let tope = total - visibles;
        let y = (m.y - r.y).clamp(0, r.alto.max(1)) as u64;
        Some((y * tope as u64 / r.alto.max(1) as u64) as usize)
    }
}

pub struct Clic {
    pub derecho: bool,
    pub doble: bool,
    pub medio: bool,
}

/// Una lista con un renglón elegido.
#[derive(Default)]
pub struct Lista {
    pub elegido: usize,
    pub primero: usize,
    /// Para quien pinta sus propios renglones o celdas.
    pub barra: Barra,
    ultimo: Option<(usize, Instante)>,
    /// Falta desplazar hasta el elegido.
    revelar: bool,
}

impl Lista {
    pub fn visibles(area: Rect, escena_renglon: i32) -> usize {
        (area.alto / escena_renglon.max(1)).max(1) as usize
    }

    pub fn ajustar(&mut self, total: usize, visibles: usize) {
        self.elegido = self.elegido.min(total.saturating_sub(1));
        self.primero = self.primero.min(total.saturating_sub(visibles));
        if core::mem::take(&mut self.revelar) {
            self.elegir(self.elegido, visibles);
        }
    }

    /// Elige uno y lo deja a la vista en el próximo dibujo.
    pub fn senalar(&mut self, i: usize) {
        (self.elegido, self.revelar) = (i, true);
    }

    pub fn elegir(&mut self, i: usize, visibles: usize) {
        self.elegido = i;
        if i < self.primero {
            self.primero = i;
        } else if i >= self.primero + visibles {
            self.primero = i + 1 - visibles;
        }
    }

    pub fn tecla(&mut self, t: &Tecla, total: usize, visibles: usize) -> bool {
        if total == 0 {
            return false;
        }
        let i = self.elegido;
        let nuevo = match t.codigo {
            tecla::ARRIBA => i.saturating_sub(1),
            tecla::ABAJO => i + 1,
            tecla::RE_PAG => i.saturating_sub(visibles),
            tecla::AV_PAG => i + visibles,
            tecla::INICIO => 0,
            tecla::FIN => total,
            _ => return false,
        };
        self.elegir(nuevo.min(total - 1), visibles);
        true
    }

    pub fn rueda(&mut self, pasos: i32, total: usize, visibles: usize) {
        let tope = total.saturating_sub(visibles) as i64;
        self.primero = (self.primero as i64 - i64::from(pasos)).clamp(0, tope) as usize;
    }

    /// `area` incluye la barra, a la derecha, de ancho `ancho_de_barra`.
    pub fn raton(&mut self, area: Rect, alto: i32, ancho_de_barra: i32, total: usize, m: Raton) -> Option<Clic> {
        let visibles = Lista::visibles(area, alto);
        let barra = Rect::nuevo(area.derecha() - ancho_de_barra, area.y, ancho_de_barra, area.alto);
        if let Some(p) = self.barra.raton(barra, m, visibles, total) {
            self.primero = p;
            return None;
        }
        let derecho = m.pulsado(DERECHO);
        let medio = m.pulsado(MEDIO);
        if !m.en(area) || m.en(barra) || !(derecho || medio || m.pulsado(IZQUIERDO)) {
            return None;
        }
        let indice = self.primero + ((m.y - area.y) / alto.max(1)) as usize;
        if indice >= total {
            return None;
        }
        Some(self.tocar(indice, m))
    }

    /// Elige `indice` por una pulsación y dice de qué clase fue.
    pub fn tocar(&mut self, indice: usize, m: Raton) -> Clic {
        let (derecho, medio) = (m.pulsado(DERECHO), m.pulsado(MEDIO));
        let ahora = Instante::ahora();
        let otro = derecho || medio;
        let doble =
            !otro && self.ultimo.is_some_and(|(i, a)| i == indice && ahora.duracion_desde(a) < Duracion::desde_ms(500));
        self.ultimo = (!otro && !doble).then_some((indice, ahora));
        self.elegido = indice;
        Clic { derecho, doble, medio }
    }

    /// El fondo de un renglón en `r`, elegido o no, y el color de su texto.
    pub fn renglon(escena: &mut Escena, r: Rect, elegido: bool) -> u32 {
        let estados: &[Estado] = if elegido { &[Estado::Elegido] } else { &[] };
        let e = escena.estilo_en(Control::Fila, r, estados);
        escena.caja(r, &e);
        e.color
    }

    /// Dibuja la barra y el fondo del elegido; llama `fila` por cada visible,
    /// con el color de `[fila]` como `tema.texto`.
    pub fn dibujar(&self, escena: &mut Escena, area: Rect, total: usize, mut fila: impl FnMut(&mut Escena, usize, Rect)) {
        if area.vacio() {
            return;
        }
        let alto = escena.alto_fila();
        let visibles = Lista::visibles(area, alto);
        let barra_ancho = ancho_desplazamiento(escena);
        let ancho = area.ancho - barra_ancho;
        let fondo = escena.estilo(Control::Lista, &[]);
        escena.caja(area, &fondo);
        let texto = escena.tema.texto;
        for (n, i) in (self.primero..total).take(visibles).enumerate() {
            let r = Rect::nuevo(area.x, area.y + n as i32 * alto, ancho, alto);
            escena.tema.texto = Lista::renglon(escena, r, i == self.elegido);
            fila(escena, i, r);
        }
        escena.tema.texto = texto;
        let barra = Rect::nuevo(area.x + ancho, area.y, barra_ancho, area.alto);
        self.barra.dibujar(escena, barra, self.primero, visibles, total);
    }
}

/// Un renglón de texto que se edita.
#[derive(Default)]
pub struct Campo {
    texto: Vec<char>,
    cursor: usize,
    ancla: Option<usize>,
    desde: usize,
    pub oculto: bool,
}

impl Campo {
    pub fn nuevo(inicial: &str) -> Campo {
        let texto: Vec<char> = inicial.chars().collect();
        Campo { cursor: texto.len(), ancla: (!texto.is_empty()).then_some(0), texto, desde: 0, oculto: false }
    }

    pub fn valor(&self) -> String {
        self.texto.iter().collect()
    }

    fn tramo(&self) -> Option<(usize, usize)> {
        self.ancla.filter(|&a| a != self.cursor).map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }

    fn meter(&mut self, s: &str) {
        if let Some((a, b)) = self.tramo() {
            self.texto.drain(a..b);
            self.cursor = a;
        }
        for c in s.chars().filter(|c| !c.is_control()) {
            self.texto.insert(self.cursor, c);
            self.cursor += 1;
        }
        self.ancla = None;
    }

    pub fn tecla(&mut self, t: &Tecla, esc: &Escritorio) -> bool {
        let largo = self.texto.len();
        let mover = |c: &mut Campo, a: usize| {
            c.ancla = if t.mayus { c.ancla.or(Some(c.cursor)) } else { None };
            c.cursor = a;
        };
        if t.es_ctrl('a') {
            (self.ancla, self.cursor) = (Some(0), largo);
        } else if t.es_ctrl('c') || t.es_ctrl('x') {
            if let (Some((a, b)), false) = (self.tramo(), self.oculto) {
                let s: String = self.texto[a..b].iter().collect();
                if let Err(f) = esc.copiar(&s) {
                    nv::eprintln!("aplicaciones: no se pudo copiar: {}", f);
                } else if t.es_ctrl('x') {
                    self.meter("");
                }
            }
        } else if t.es_ctrl('v') {
            match esc.pegar() {
                Ok(s) => self.meter(&s),
                Err(f) => nv::eprintln!("aplicaciones: no se pudo pegar: {}", f),
            }
        } else if t.codigo == tecla::IZQUIERDA {
            mover(self, self.cursor.saturating_sub(1));
        } else if t.codigo == tecla::DERECHA {
            mover(self, (self.cursor + 1).min(largo));
        } else if t.codigo == tecla::INICIO {
            mover(self, 0);
        } else if t.codigo == tecla::FIN {
            mover(self, largo);
        } else if t.codigo == tecla::RETROCESO || t.codigo == tecla::SUPRIMIR {
            if self.tramo().is_none() {
                let otro = if t.codigo == tecla::RETROCESO { self.cursor.saturating_sub(1) } else { (self.cursor + 1).min(largo) };
                self.ancla = Some(otro);
            }
            self.meter("");
        } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
            && !c.is_control()
        {
            let mut b = [0u8; 4];
            self.meter(c.encode_utf8(&mut b));
        } else {
            return false;
        }
        true
    }

    /// Clic o arrastre dentro del campo, de una ventana con letra de `em`.
    pub fn raton(&mut self, r: Rect, em: i32, m: Raton) {
        if m.botones & IZQUIERDO == 0 || !m.en(r) {
            return;
        }
        // El texto empieza medio carácter adentro del campo.
        let x = (m.x - r.x - em / 2).max(0);
        let i = (self.desde + (x / em.max(1)) as usize).min(self.texto.len());
        if m.pulsado(IZQUIERDO) {
            self.ancla = Some(i);
        }
        self.cursor = i;
    }

    pub fn dibujar(&mut self, escena: &mut Escena, r: Rect, enfocado: bool) {
        if r.vacio() {
            return;
        }
        let t = escena.tema;
        let (em, alto) = (escena.em(), escena.celda());
        let estados: &[Estado] = if enfocado { &[Estado::Foco] } else { &[] };
        let estilo = escena.estilo_en(Control::Campo, r, estados);
        escena.caja(r, &estilo);
        let dentro = Rect::nuevo(r.x + em / 2, r.y + (r.alto - alto) / 2, r.ancho - em, alto);
        let caben = (dentro.ancho / em).max(1) as usize;
        if self.cursor < self.desde {
            self.desde = self.cursor;
        } else if self.cursor >= self.desde + caben {
            self.desde = self.cursor + 1 - caben;
        }
        let tramo = if enfocado { self.tramo() } else { None };
        let texto = estilo.color;
        let celdas = (self.desde..(self.desde + caben).min(self.texto.len() + 1))
            .map(|i| {
                let c = match self.texto.get(i) {
                    Some(_) if self.oculto => '*',
                    Some(&c) => c,
                    None => ' ',
                };
                if enfocado && i == self.cursor {
                    (c, t.fondo, t.acento)
                } else if tramo.is_some_and(|(a, b)| i >= a && i < b) {
                    (c, texto, t.tenue)
                } else {
                    (c, texto, 0)
                }
            })
            .collect();
        escena.poner(dentro, Pieza::Celdas(celdas));
    }
}

/// Menú contextual.
pub struct Menu {
    x: i32,
    y: i32,
    opciones: Vec<(Cow<'static, str>, u32)>,
    elegido: usize,
}

pub enum DeMenu {
    Nada,
    Cerrar,
    Elegido(u32),
}

impl Menu {
    pub fn nuevo<T: Into<Cow<'static, str>>>(x: i32, y: i32, opciones: Vec<(T, u32)>) -> Menu {
        let opciones = opciones.into_iter().map(|(texto, que)| (texto.into(), que)).collect();
        Menu { x, y, opciones, elegido: 0 }
    }

    fn caja(&self, escena: &Escena) -> Rect {
        let letras = self.opciones.iter().map(|o| escena.medir(&escena.estilos.rotulo(&o.0))).max().unwrap_or(0);
        let (ancho, alto) = (letras + 2 * escena.em(), self.opciones.len() as i32 * escena.alto_fila() + 8);
        Rect::nuevo(self.x.min(escena.ancho - ancho).max(0), self.y.min(escena.alto - alto).max(0), ancho, alto)
    }

    pub fn dibujar(&self, escena: &mut Escena) {
        let r = self.caja(escena);
        let e = escena.estilo(Control::Menu, &[]);
        escena.caja(r, &e);
        let (alto, em) = (escena.alto_fila(), escena.em());
        let estilos = escena.estilos.clone();
        for (i, (texto, _)) in self.opciones.iter().enumerate() {
            let f = Rect::nuevo(r.x + 4, r.y + 4 + i as i32 * alto, r.ancho - 8, alto);
            if i == self.elegido {
                Lista::renglon(escena, f, true);
            }
            escena.letrero(Rect::nuevo(f.x + em / 2, f.y, f.ancho - em / 2, f.alto), estilos.rotulo(texto), &e);
        }
    }

    pub fn suceso(&mut self, escena: &Escena, s: &Suceso) -> DeMenu {
        let n = self.opciones.len().max(1);
        match s {
            Suceso::Tecla(t) if t.presionada => match t.codigo {
                tecla::ARRIBA => self.elegido = (self.elegido + n - 1) % n,
                tecla::ABAJO => self.elegido = (self.elegido + 1) % n,
                tecla::ESCAPE => return DeMenu::Cerrar,
                _ if t.es_entrar() => return self.opciones.get(self.elegido).map_or(DeMenu::Cerrar, |o| DeMenu::Elegido(o.1)),
                _ => {}
            },
            Suceso::Raton { .. } => {
                let (Some(m), r) = (Raton::de(s), self.caja(escena)) else { return DeMenu::Nada };
                let i = ((m.y - r.y - 4) / escena.alto_fila()).max(0) as usize;
                if m.en(r) && i < self.opciones.len() {
                    self.elegido = i;
                    if m.pulsado(IZQUIERDO) {
                        return DeMenu::Elegido(self.opciones[i].1);
                    }
                } else if m.pulsado(IZQUIERDO) || m.pulsado(DERECHO) {
                    return DeMenu::Cerrar;
                }
            }
            _ => {}
        }
        DeMenu::Nada
    }
}

/// Diálogo modal: texto (con desplazamiento), un campo opcional y botones. El
/// primero acepta; el último es a donde lleva `Escape`.
pub struct Dialogo {
    titulo: String,
    texto: String,
    pub campo: Option<Campo>,
    botones: Vec<&'static str>,
    /// El campo es 0 si lo hay; después los botones.
    foco: usize,
    primero: usize,
}

struct Sitios {
    todo: Rect,
    titulo: Rect,
    texto: Rect,
    campo: Rect,
    botones: Vec<Rect>,
    renglones: Vec<String>,
}

/// Parte el texto en renglones de a lo más `ancho` caracteres.
fn partir(texto: &str, ancho: usize) -> Vec<String> {
    let mut lista = Vec::new();
    for renglon in texto.lines() {
        let c: Vec<char> = renglon.chars().collect();
        let mut i = 0;
        while c.len() - i > ancho {
            let corte = c[i..i + ancho].iter().rposition(|&x| x == ' ').map_or(ancho, |p| p + 1);
            lista.push(c[i..i + corte].iter().collect());
            i += corte;
        }
        lista.push(c[i..].iter().collect());
    }
    lista
}

impl Dialogo {
    pub fn nuevo(titulo: impl Into<String>, texto: impl Into<String>, campo: Option<Campo>, botones: &[&'static str]) -> Dialogo {
        Dialogo { titulo: titulo.into(), texto: texto.into(), campo, botones: botones.to_vec(), foco: 0, primero: 0 }
    }

    /// Para decir un fallo entero.
    pub fn error(titulo: &str, texto: impl Into<String>) -> Dialogo {
        Dialogo::nuevo(titulo, texto, None, &["Cerrar"])
    }

    /// Dónde empieza el foco (el campo es 0 si lo hay; después los botones).
    pub fn enfocar(&mut self, foco: usize) {
        self.foco = foco;
    }

    fn sitios(&self, escena: &Escena) -> Sitios {
        let (em, r, boton) = (escena.em(), escena.renglon(), alto_boton(escena));
        let pedido = escena.estilo(Control::Dialogo, &[]).caja.ancho.filter(|a| *a > 0);
        let ancho = pedido.unwrap_or(64 * em).min(escena.ancho - em).max(16 * em);
        let renglones = partir(&self.texto, ((ancho - 2 * em) / em).max(1) as usize);
        let campo = if self.campo.is_some() { boton + em } else { 0 };
        let fijo = r + em + campo + boton + 2 * em;
        let caben = ((escena.alto - fijo) / r).max(1) as usize;
        let alto_texto = renglones.len().min(caben) as i32 * r;
        let alto = fijo + alto_texto;
        let todo = Rect::nuevo((escena.ancho - ancho) / 2, ((escena.alto - alto) / 2).max(0), ancho, alto);
        let (x, util) = (todo.x + em, ancho - 2 * em);
        let titulo = Rect::nuevo(x, todo.y + em / 2, util, r);
        let texto = Rect::nuevo(x, titulo.abajo() + em / 2, util, alto_texto);
        let campo_r = Rect::nuevo(x, texto.abajo() + em, util, boton);
        let y = todo.abajo() - boton - em;
        let mut derecha = todo.derecha() - em;
        let mut botones: Vec<Rect> = self
            .botones
            .iter()
            .rev()
            .map(|b| {
                let a = ancho_boton(escena, b);
                derecha -= a;
                let rect = Rect::nuevo(derecha, y, a, boton);
                derecha -= em;
                rect
            })
            .collect();
        botones.reverse();
        Sitios { todo, titulo, texto, campo: campo_r, botones, renglones }
    }

    pub fn dibujar(&mut self, escena: &mut Escena) {
        let (c, t) = (self.sitios(escena), escena.tema);
        escena.fondo(Rect::nuevo(0, 0, escena.ancho, escena.alto), 0x8000_0000);
        let estilo = escena.estilo(Control::Dialogo, &[]);
        escena.caja(c.todo, &estilo);
        escena.texto(c.titulo, self.titulo.as_str(), t.acento);
        let r = escena.renglon();
        let caben = (c.texto.alto / r).max(0) as usize;
        self.primero = self.primero.min(c.renglones.len().saturating_sub(caben));
        for (n, linea) in c.renglones.iter().skip(self.primero).take(caben).enumerate() {
            escena.texto(Rect::nuevo(c.texto.x, c.texto.y + n as i32 * r, c.texto.ancho, r), linea.as_str(), estilo.color);
        }
        if c.renglones.len() > caben {
            let barra = Rect::nuevo(c.texto.derecha(), c.texto.y, escena.em() / 2, c.texto.alto);
            Barra::default().dibujar(escena, barra, self.primero, caben, c.renglones.len());
        }
        let desfase = usize::from(self.campo.is_some());
        if let Some(campo) = &mut self.campo {
            campo.dibujar(escena, c.campo, self.foco == 0);
        }
        for (i, (rect, texto)) in c.botones.iter().zip(&self.botones).enumerate() {
            let estados: &[Estado] = if self.foco == i + desfase { &[Estado::Foco, Estado::Elegido] } else { &[] };
            boton_de(escena, *rect, texto, Control::Boton, estados);
        }
    }

    /// El botón elegido, si ya se eligió.
    pub fn suceso(&mut self, escena: &Escena, s: &Suceso, esc: &Escritorio) -> Option<usize> {
        let c = self.sitios(escena);
        let desfase = usize::from(self.campo.is_some());
        let total = self.botones.len() + desfase;
        match s {
            Suceso::Tecla(t) if t.presionada => {
                if t.codigo == tecla::ESCAPE {
                    return Some(self.botones.len() - 1);
                }
                if t.es_entrar() {
                    return Some(self.foco.saturating_sub(desfase));
                }
                if t.codigo == tecla::TABULADOR {
                    self.foco = (self.foco + if t.mayus { total - 1 } else { 1 }) % total;
                } else if t.codigo == tecla::ARRIBA {
                    self.primero = self.primero.saturating_sub(1);
                } else if t.codigo == tecla::ABAJO {
                    self.primero += 1;
                } else if self.foco == 0 && self.campo.is_some() {
                    if let Some(campo) = &mut self.campo {
                        campo.tecla(t, esc);
                    }
                } else if t.codigo == tecla::IZQUIERDA {
                    self.foco = self.foco.saturating_sub(1).max(desfase);
                } else if t.codigo == tecla::DERECHA {
                    self.foco = (self.foco + 1).min(total - 1);
                }
            }
            Suceso::Rueda { pasos, .. } => self.primero = (self.primero as i64 - i64::from(*pasos)).max(0) as usize,
            Suceso::Raton { .. } => {
                let m = Raton::de(s)?;
                if let Some(campo) = &mut self.campo {
                    if m.pulsado(IZQUIERDO) && m.en(c.campo) {
                        self.foco = 0;
                    }
                    campo.raton(c.campo, escena.em(), m);
                }
                if m.pulsado(IZQUIERDO) {
                    return c.botones.iter().position(|r| m.en(*r));
                }
            }
            _ => {}
        }
        None
    }
}
