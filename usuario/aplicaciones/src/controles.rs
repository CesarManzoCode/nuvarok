//! Los pocos controles propios: botón, barra de desplazamiento, lista, campo
//! de texto, menú contextual y diálogo. Todos con ratón y con teclado.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, Suceso};
use nv::tiempo::{Duracion, Instante};
use biblioteca as nv;

use crate::base::{Escena, Pieza};

pub const IZQUIERDO: u32 = 1 << 0;
pub const DERECHO: u32 = 1 << 1;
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

pub fn boton(escena: &mut Escena, r: Rect, texto: &str, marcado: bool) {
    let t = escena.tema;
    escena.redondo(r, t.realce);
    if marcado {
        escena.marco(r, t.acento);
    }
    escena.texto(r.encoger(escena.em() / 2), texto, t.texto);
}

/// Una fila de botones que pasa al renglón siguiente si no caben. Devuelve
/// cada rectángulo y el alto que ocuparon.
pub fn botonera(escena: &Escena, textos: &[&str]) -> (Vec<Rect>, i32) {
    let (em, alto) = (escena.em(), 24 * escena.e);
    let (mut x, mut y) = (em / 2, em / 2);
    let mut lista = Vec::new();
    for t in textos {
        let ancho = dibujo::ancho_texto(t, escena.e) + 2 * em;
        if x + ancho > escena.ancho && x > em / 2 {
            (x, y) = (em / 2, y + alto + em / 2);
        }
        lista.push(Rect::nuevo(x, y, ancho, alto));
        x += ancho + em / 2;
    }
    (lista, y + alto + em / 2)
}

/// Barra de desplazamiento vertical.
#[derive(Default)]
pub struct Barra {
    arrastrando: bool,
}

pub fn ancho_barra(e: i32) -> i32 {
    10 * e
}

impl Barra {
    pub fn dibujar(&self, escena: &mut Escena, r: Rect, primero: usize, visibles: usize, total: usize) {
        let t = escena.tema;
        escena.fondo(r, t.fondo);
        if total <= visibles || r.alto <= 0 {
            return;
        }
        let alto = ((r.alto as i64 * visibles as i64 / total as i64) as i32).max(12 * escena.e).min(r.alto);
        let y = r.y + (i64::from(r.alto - alto) * primero as i64 / (total - visibles) as i64) as i32;
        escena.redondo(Rect::nuevo(r.x + 2, y, r.ancho - 4, alto), if self.arrastrando { t.acento } else { t.tenue });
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
}

/// Una lista con un renglón elegido.
#[derive(Default)]
pub struct Lista {
    pub elegido: usize,
    pub primero: usize,
    barra: Barra,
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

    /// `area` incluye la barra, a la derecha.
    pub fn raton(&mut self, area: Rect, alto: i32, e: i32, total: usize, m: Raton) -> Option<Clic> {
        let visibles = Lista::visibles(area, alto);
        let barra = Rect::nuevo(area.derecha() - ancho_barra(e), area.y, ancho_barra(e), area.alto);
        if let Some(p) = self.barra.raton(barra, m, visibles, total) {
            self.primero = p;
            return None;
        }
        let derecho = m.pulsado(DERECHO);
        if !m.en(area) || m.en(barra) || !(derecho || m.pulsado(IZQUIERDO)) {
            return None;
        }
        let indice = self.primero + ((m.y - area.y) / alto) as usize;
        if indice >= total {
            return None;
        }
        let ahora = Instante::ahora();
        let doble = !derecho
            && self.ultimo.is_some_and(|(i, a)| i == indice && ahora.duracion_desde(a) < Duracion::desde_ms(500));
        self.ultimo = (!derecho && !doble).then_some((indice, ahora));
        self.elegido = indice;
        Some(Clic { derecho, doble })
    }

    /// Dibuja la barra y el fondo del elegido; llama `fila` por cada visible.
    pub fn dibujar(&self, escena: &mut Escena, area: Rect, total: usize, mut fila: impl FnMut(&mut Escena, usize, Rect)) {
        let alto = escena.renglon();
        let visibles = Lista::visibles(area, alto);
        let ancho = area.ancho - ancho_barra(escena.e);
        for (n, i) in (self.primero..total).take(visibles).enumerate() {
            let r = Rect::nuevo(area.x, area.y + n as i32 * alto, ancho, alto);
            if i == self.elegido {
                let t = escena.tema;
                escena.redondo(r, t.realce);
            }
            fila(escena, i, r);
        }
        let barra = Rect::nuevo(area.x + ancho, area.y, ancho_barra(escena.e), area.alto);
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

    /// Clic o arrastre dentro del campo.
    pub fn raton(&mut self, r: Rect, e: i32, m: Raton) {
        if m.botones & IZQUIERDO == 0 || !m.en(r) {
            return;
        }
        // El texto empieza medio carácter adentro del campo.
        let x = (m.x - r.x - 4 * e).max(0);
        let i = (self.desde + (x / (8 * e)) as usize).min(self.texto.len());
        if m.pulsado(IZQUIERDO) {
            self.ancla = Some(i);
        }
        self.cursor = i;
    }

    pub fn dibujar(&mut self, escena: &mut Escena, r: Rect, enfocado: bool) {
        let t = escena.tema;
        let em = escena.em();
        escena.redondo(r, t.realce);
        escena.marco(r, if enfocado { t.acento } else { t.tenue });
        let dentro = Rect::nuevo(r.x + em / 2, r.y + (r.alto - 16 * escena.e) / 2, r.ancho - em, 16 * escena.e);
        let caben = (dentro.ancho / em).max(1) as usize;
        if self.cursor < self.desde {
            self.desde = self.cursor;
        } else if self.cursor >= self.desde + caben {
            self.desde = self.cursor + 1 - caben;
        }
        let tramo = if enfocado { self.tramo() } else { None };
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
                    (c, t.texto, t.tenue)
                } else {
                    (c, t.texto, 0)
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
        let letras = self.opciones.iter().map(|o| o.0.chars().count()).max().unwrap_or(0) as i32;
        let (ancho, alto) = ((letras + 2) * escena.em(), self.opciones.len() as i32 * escena.renglon() + 8);
        Rect::nuevo(self.x.min(escena.ancho - ancho).max(0), self.y.min(escena.alto - alto).max(0), ancho, alto)
    }

    pub fn dibujar(&self, escena: &mut Escena) {
        let (r, t) = (self.caja(escena), escena.tema);
        escena.redondo(r, t.fondo);
        escena.marco(r, t.acento);
        for (i, (texto, _)) in self.opciones.iter().enumerate() {
            let f = Rect::nuevo(r.x + 4, r.y + 4 + i as i32 * escena.renglon(), r.ancho - 8, escena.renglon());
            if i == self.elegido {
                escena.redondo(f, t.realce);
            }
            escena.texto(Rect::nuevo(f.x + escena.em() / 2, f.y, f.ancho - escena.em() / 2, f.alto), &**texto, t.texto);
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
                let i = ((m.y - r.y - 4) / escena.renglon()).max(0) as usize;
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

struct Caja {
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

    fn caja(&self, escena: &Escena) -> Caja {
        let (em, r) = (escena.em(), escena.renglon());
        let ancho = (64 * em).min(escena.ancho - em).max(16 * em);
        let renglones = partir(&self.texto, ((ancho - 2 * em) / em).max(1) as usize);
        let campo = if self.campo.is_some() { 24 * escena.e + em } else { 0 };
        let fijo = r + em + campo + 24 * escena.e + 2 * em;
        let caben = ((escena.alto - fijo) / r).max(1) as usize;
        let alto_texto = renglones.len().min(caben) as i32 * r;
        let alto = fijo + alto_texto;
        let todo = Rect::nuevo((escena.ancho - ancho) / 2, ((escena.alto - alto) / 2).max(0), ancho, alto);
        let (x, util) = (todo.x + em, ancho - 2 * em);
        let titulo = Rect::nuevo(x, todo.y + em / 2, util, r);
        let texto = Rect::nuevo(x, titulo.abajo() + em / 2, util, alto_texto);
        let campo_r = Rect::nuevo(x, texto.abajo() + em, util, 24 * escena.e);
        let y = todo.abajo() - 24 * escena.e - em;
        let mut derecha = todo.derecha() - em;
        let mut botones: Vec<Rect> = self
            .botones
            .iter()
            .rev()
            .map(|b| {
                let a = dibujo::ancho_texto(b, escena.e) + 2 * em;
                derecha -= a;
                let rect = Rect::nuevo(derecha, y, a, 24 * escena.e);
                derecha -= em;
                rect
            })
            .collect();
        botones.reverse();
        Caja { todo, titulo, texto, campo: campo_r, botones, renglones }
    }

    pub fn dibujar(&mut self, escena: &mut Escena) {
        let (c, t) = (self.caja(escena), escena.tema);
        escena.fondo(Rect::nuevo(0, 0, escena.ancho, escena.alto), 0x8000_0000);
        escena.redondo(c.todo, t.fondo);
        escena.marco(c.todo, t.acento);
        escena.texto(c.titulo, self.titulo.as_str(), t.acento);
        let r = escena.renglon();
        let caben = (c.texto.alto / r).max(0) as usize;
        self.primero = self.primero.min(c.renglones.len().saturating_sub(caben));
        for (n, linea) in c.renglones.iter().skip(self.primero).take(caben).enumerate() {
            escena.texto(Rect::nuevo(c.texto.x, c.texto.y + n as i32 * r, c.texto.ancho, r), linea.as_str(), t.texto);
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
            boton(escena, *rect, texto, self.foco == i + desfase);
        }
    }

    /// El botón elegido, si ya se eligió.
    pub fn suceso(&mut self, escena: &Escena, s: &Suceso, esc: &Escritorio) -> Option<usize> {
        let c = self.caja(escena);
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
                    campo.raton(c.campo, escena.e, m);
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
