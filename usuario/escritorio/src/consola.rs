//! Una terminal que muestra el escritorio en una ventana propia, para los
//! programas del sistema que se abren desde el lanzador y no dibujan la suya.

use alloc::collections::VecDeque;
use alloc::string::String;

use biblioteca as nv;
use dibujo::rejilla::{Apariencia, Capacidades, FormaCursor, Rejilla, pintar_celda};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;
use entorno::configuracion::color;
use entorno::terminal::{Entrada, Tecla, tecla};
use nv::{Canal, Error};

use crate::gestor::Contenido;

/// Número de renglón (`Rejilla::linea`) y columna.
type Punto = (u64, u32);

/// Lo que una tecla le pide al escritorio.
pub enum Pide {
    Nada,
    Copiar(String),
    Pegar,
}

pub struct Consola {
    pub canal: Canal,
    pub nombre: String,
    pub rejilla: Rejilla,
    /// Nace con lo primero que el programa escribe; la de uno que abre su propia
    /// ventana, solo si se pide (`escritorio.mostrar_terminal`) o si falla.
    pub ventana: Option<u32>,
    /// El programa abre su propia ventana: esta solo lleva sus mensajes.
    pub aparte: bool,
    /// Falló sin abrir nada: lo que dijo se pone a la vista.
    pub por_mostrar: bool,
    /// Ya escribió algo.
    pub escrita: bool,
    /// El programa cerró el canal.
    pub cerrada: bool,
    /// La escala con que se dibujó, para saber en qué celda está el ratón.
    escala: i32,
    /// Lo que no cupo en el canal, en el orden en que se produjo.
    pendientes: VecDeque<Entrada>,
    /// Falta aplicarle lo de `[terminal]`.
    pub por_vestir: bool,
    vestido: Vestido,
    /// Dónde empezó lo elegido y dónde va.
    seleccion: Option<(Punto, Punto)>,
    arrastrando: bool,
    /// Con mayús el ratón elige aunque lo pida el programa.
    mayus: bool,
}

/// Lo de `[terminal]` que la consola usa además de la rejilla.
#[derive(Default)]
struct Vestido {
    frente: Option<u32>,
    fondo: Option<u32>,
    cursor: Option<u32>,
    cursor_texto: Option<u32>,
    grosor_barra: i32,
    grosor_subrayado: i32,
    rueda: i32,
    opacidad: u32,
}

impl Consola {
    pub fn nueva(canal: Canal, nombre: String, aparte: bool) -> Consola {
        let mut rejilla = Rejilla::nueva(80, 25);
        rejilla.habilitar(Capacidades { teclado: true, colores: true, titulo: true, ..Capacidades::default() });
        let vestido = Vestido { grosor_barra: 2, grosor_subrayado: 2, rueda: 1, opacidad: 100, ..Vestido::default() };
        let mut c = Consola { canal, nombre, rejilla, ventana: None, aparte, por_mostrar: false, escrita: false, cerrada: false, escala: 1, pendientes: VecDeque::new(), por_vestir: true, vestido, seleccion: None, arrastrando: false, mayus: false };
        c.mandar(Entrada::Tamano(80, 25));
        c
    }

    /// Aplica `[terminal]` si hace falta; `true` si lo hizo y hay que repintar.
    pub fn vestir(&mut self, a: &Ajustes) -> bool {
        if !core::mem::take(&mut self.por_vestir) {
            return false;
        }
        let ap = Apariencia::de(a, "");
        ap.aplicar(&mut self.rejilla);
        let o = a.objeto("terminal", "", "");
        self.rejilla.habilitar(Capacidades {
            teclado: o.si("teclado_kitty", true),
            colores: o.si("colores_programas", true),
            titulo: o.si("titulo_programa", true),
            ..Capacidades::default()
        });
        let tinta = |k: &str| o.texto(k).and_then(color);
        let n = |k: &str, f: i64| o.entero(k, f).clamp(1, 100) as i32;
        self.vestido = Vestido {
            frente: ap.frente,
            fondo: ap.fondo,
            // El de fábrica es el acento heredado: la consola sigue invirtiendo.
            cursor: tinta("cursor_color").filter(|c| Some(*c) != a.texto("colores.acento").and_then(color)),
            cursor_texto: tinta("cursor_texto"),
            grosor_barra: n("cursor_grosor_barra", 2),
            grosor_subrayado: n("cursor_grosor_subrayado", 2),
            rueda: n("rueda_renglones", 1),
            opacidad: o.entero("fondo_opacidad", 100).clamp(0, 100) as u32,
        };
        true
    }

    fn mandar(&mut self, e: Entrada) {
        // De dos tamaños seguidos solo importa el último.
        if matches!(e, Entrada::Tamano(..))
            && let Some(ultima @ Entrada::Tamano(..)) = self.pendientes.back_mut()
        {
            *ultima = e;
        } else {
            self.pendientes.push_back(e);
        }
        self.vaciar();
    }

    /// Manda en orden lo que quepa, sin esperar; `true` si algo aguarda lugar.
    pub fn vaciar(&mut self) -> bool {
        while let Some(e) = self.pendientes.front() {
            match self.canal.escribir(&e.bytes()) {
                Err(Error::DebeEsperar) => return true,
                // Sin nadie al otro lado no hay a quién mandarlo.
                Err(Error::ParCerrado) => self.pendientes.clear(),
                // Entregado, o un mensaje que nunca se podrá mandar.
                _ => drop(self.pendientes.pop_front()),
            }
        }
        false
    }

    fn mandar_todas(&mut self, v: impl IntoIterator<Item = Entrada>) {
        for e in v {
            self.mandar(e);
        }
    }

    fn celda_en(&self, x: i32, y: i32) -> (u32, u32) {
        let (columnas, filas) = self.rejilla.tamano();
        let e = self.escala.max(1);
        (((x / (8 * e)).max(0) as u32).min(columnas - 1), ((y / (16 * e)).max(0) as u32).min(filas - 1))
    }

    /// `true` si cambió lo elegido y hay que pintar.
    pub fn raton(&mut self, x: i32, y: i32, botones: u32, cambiados: u32) -> bool {
        let (c, f) = self.celda_en(x, y);
        let aqui = (self.rejilla.linea(f), c);
        let suyo = self.rejilla.quiere_raton() && self.rejilla.atras() == 0 && !self.mayus;
        if self.arrastrando {
            self.arrastrando = botones & 1 != 0;
            return match &mut self.seleccion {
                Some(s) if s.1 != aqui => {
                    s.1 = aqui;
                    true
                }
                _ => false,
            };
        }
        let habia = cambiados != 0 && self.seleccion.take().is_some();
        if !suyo {
            if botones & cambiados & 1 != 0 {
                (self.seleccion, self.arrastrando) = (Some((aqui, aqui)), true);
            }
            return habia;
        }
        let v = self.rejilla.raton_de_bits(botones, cambiados, c, f);
        self.mandar_todas(v);
        habia
    }

    /// Lo elegido en orden, con las dos celdas incluidas.
    fn elegido(&self) -> Option<(Punto, Punto)> {
        self.seleccion.filter(|(a, b)| a != b).map(|(a, b)| (a.min(b), a.max(b)))
    }

    fn texto_elegido(&self) -> Option<String> {
        let (a, b) = self.elegido()?;
        let columnas = self.rejilla.tamano().0;
        let mut s = String::new();
        for n in a.0..=b.0 {
            if n > a.0 {
                s.push('\n');
            }
            let desde = if n == a.0 { a.1 } else { 0 };
            let hasta = if n == b.0 { b.1 + 1 } else { columnas };
            s.push_str(self.rejilla.texto_en(n, desde, hasta.min(columnas)).trim_end_matches([' ', '\0']));
        }
        Some(s)
    }

    pub fn pegar(&mut self, texto: &str) {
        let v = self.rejilla.pegado(texto);
        self.mandar_todas(v);
    }

    pub fn rueda(&mut self, x: i32, y: i32, pasos: i32) {
        let (c, f) = self.celda_en(x, y);
        let pasos = if self.rejilla.rueda_es_del_programa() { pasos } else { pasos.saturating_mul(self.vestido.rueda) };
        let v = self.rejilla.rueda(pasos, c, f);
        self.mandar_todas(v);
    }

    pub fn foco(&mut self, tiene: bool) {
        // Lo que se suelte sin el foco no llega.
        self.mayus &= tiene;
        let v = self.rejilla.foco(tiene);
        self.mandar_todas(v);
    }

    /// Lee lo que escribió: (hay algo nuevo, el programa acaba de cerrar el canal).
    pub fn leer(&mut self) -> (bool, bool) {
        if self.cerrada {
            return (false, false);
        }
        let mut cambio = false;
        // Con tope, para que uno que no calla no pare el escritorio.
        for _ in 0..64 {
            match self.canal.leer() {
                Ok(m) => {
                    // Lo elegido se suelta solo si cambió su texto.
                    let antes = self.texto_elegido();
                    self.rejilla.escribir(&String::from_utf8_lossy(&m.datos));
                    if antes.is_some() && self.texto_elegido() != antes {
                        self.seleccion = None;
                    }
                    let respuestas = self.rejilla.respuestas();
                    // Uno que pregunta sin leer no hace crecer la cola sin fin.
                    if self.pendientes.len() < 4096 {
                        self.mandar_todas(respuestas);
                    }
                    self.escrita = true;
                    cambio = true;
                }
                Err(Error::DebeEsperar) => return (cambio, false),
                Err(_) => {
                    self.cerrada = true;
                    return (cambio, true);
                }
            }
        }
        (cambio, false)
    }

    pub fn tecla(&mut self, t: Tecla) -> Pide {
        self.mayus = if matches!(t.codigo, tecla::MAYUS_IZQ | tecla::MAYUS_DER) { t.presionada } else { t.mayus };
        if t.mayus && (t.es_ctrl('c') || t.es_ctrl('v')) {
            return match self.texto_elegido() {
                _ if !t.presionada => Pide::Nada,
                _ if t.es_ctrl('v') => Pide::Pegar,
                Some(s) => Pide::Copiar(s),
                None => Pide::Nada,
            };
        }
        let Some(e) = self.rejilla.tecla(t) else { return Pide::Nada };
        if t.presionada && !t.es_modificador() {
            let atras = self.rejilla.atras() as i32;
            self.rejilla.desplazar(-atras);
        }
        self.mandar(e);
        Pide::Nada
    }

    /// Ajusta la rejilla a un contenido de `ancho`×`alto` píxeles.
    pub fn medir(&mut self, ancho: i32, alto: i32, escala: i32) {
        let columnas = (ancho / (8 * escala)).max(1) as u32;
        let filas = (alto / (16 * escala)).max(1) as u32;
        if self.rejilla.tamano() != (columnas, filas) {
            self.rejilla.cambiar_tamano(columnas, filas);
            self.seleccion = None;
            self.mandar(Entrada::Tamano(columnas, filas));
        }
    }

    /// Dibuja la rejilla en `contenido`, de `ancho`×`alto`.
    pub fn pintar(&mut self, contenido: &mut Contenido, ancho: i32, alto: i32, escala: i32, (texto, fondo, realce): (u32, u32, u32)) {
        let (ancho, alto) = (ancho.clamp(1, 8192), alto.clamp(1, 8192));
        let n = ancho as usize * alto as usize;
        if contenido.pixeles.len() != n {
            contenido.pixeles.clear();
            if contenido.pixeles.try_reserve_exact(n).is_err() {
                (contenido.ancho, contenido.alto) = (0, 0);
                return;
            }
            contenido.pixeles.resize(n, fondo);
        }
        let v = &self.vestido;
        let (texto, fondo) = (v.frente.unwrap_or(texto), v.fondo.unwrap_or(fondo));
        (contenido.ancho, contenido.alto, contenido.translucido) = (ancho, alto, v.opacidad < 100);
        contenido.marca.toda();
        self.escala = escala;
        self.rejilla.colores(texto, fondo);
        // Lo que un programa haya puesto manda sobre lo configurado.
        let (texto, fondo) = self.rejilla.frente_y_fondo();
        let puesto = self.rejilla.colores_puestos().0.or(v.cursor);
        let fondo_visto = (fondo & 0x00ff_ffff) | ((fondo >> 24) * v.opacidad / 100) << 24;
        let Some(mut l) = Lienzo::nuevo(&mut contenido.pixeles, ancho as u32, alto as u32, ancho as usize) else { return };
        l.poner(l.todo(), fondo_visto);
        let (columnas, filas) = self.rejilla.tamano();
        let cursor = self.rejilla.cursor();
        let forma = self.rejilla.forma_cursor();
        let elegido = self.elegido();
        let (w, h) = (8 * escala, 16 * escala);
        // Primero los fondos: un carácter ancho invade la celda siguiente.
        for pasada in 0..2 {
            for f in 0..filas {
                for c in 0..columnas {
                    let mut celda = self.rejilla.celda(c, f);
                    let (x, y) = (c as i32 * w, f as i32 * h);
                    let aqui = (self.rejilla.linea(f), c);
                    if elegido.is_some_and(|(a, b)| aqui >= a && aqui <= b) {
                        celda.fondo = realce;
                    }
                    if cursor == Some((c, f)) && forma == FormaCursor::Bloque {
                        match puesto {
                            Some(k) => (celda.frente, celda.fondo) = (v.cursor_texto.unwrap_or(celda.fondo), k),
                            None => {
                                core::mem::swap(&mut celda.frente, &mut celda.fondo);
                                celda.frente = v.cursor_texto.unwrap_or(celda.frente);
                            }
                        }
                    }
                    if pasada == 1 {
                        pintar_celda(&mut l, x, y, &celda, escala);
                    } else if celda.fondo != fondo {
                        l.poner(Rect::nuevo(x, y, w, h), celda.fondo);
                    }
                }
            }
        }
        if let Some((c, f)) = cursor {
            let (x, y) = (c as i32 * w, f as i32 * h);
            match forma {
                FormaCursor::Bloque => {}
                FormaCursor::Subrayado => {
                    let g = v.grosor_subrayado * escala;
                    l.poner(Rect::nuevo(x, y + h - g, w, g), puesto.unwrap_or(texto));
                }
                FormaCursor::Barra => l.poner(Rect::nuevo(x, y, v.grosor_barra * escala, h), puesto.unwrap_or(texto)),
            }
        }
    }
}
