//! Lo que pone el escritorio por su cuenta: la barra, los menús (lanzador y
//! salir) y los avisos. Cada uno sabe dónde queda cada cosa, para dibujarla y
//! para saber qué se pulsó.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::{Lienzo, Rect, alto_texto, ancho_texto};

use crate::atajos::Accion;
use crate::estilo::{Estilo, Parte};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clic {
    Espacio(usize),
    Lanzador,
    Menu,
    Bluetooth,
    Wifi,
    Movil,
}

/// Cómo está el Wi-Fi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Senal {
    SinTarjeta,
    Apagada,
    /// Conectada con 1 a 4 barras; 0 sin conexión.
    Barras(u8),
    /// La tarjeta no arranca o no hay dirección.
    Problema,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clase {
    Texto,
    Tenue,
    /// El espacio en el que se está.
    Activo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icono {
    Ninguno,
    Programas,
    Apagar,
    Wifi(Senal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rotulo {
    rect: Rect,
    texto: String,
    clic: Option<Clic>,
    clase: Clase,
    icono: Icono,
}

/// Lo que la barra cuenta.
pub struct DatosBarra<'a> {
    pub actual: usize,
    /// Un bit por espacio con ventanas.
    pub ocupados: u32,
    pub titulo: &'a str,
    /// Porcentajes; `None` si no se saben.
    pub uso: Option<(u32, u32)>,
    pub hora: Option<(u8, u8)>,
    /// La sesión tiene el super sudo levantado y hay que decirlo.
    pub levantado: bool,
    /// `None`: no se sabe nada del servicio y no se muestra.
    pub wifi: Option<Senal>,
    /// Lo que se dice del módem celular, si hay uno.
    pub movil: Option<&'a str>,
    /// El rótulo de Bluetooth; `None` si no hay o está apagado.
    pub bluetooth: Option<&'a str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Barra {
    pub rect: Rect,
    rotulos: Vec<Rotulo>,
}

const HUECO: i32 = 8;

pub fn armar_barra(estilo: &Estilo, rect: Rect, datos: &DatosBarra<'_>) -> Barra {
    let mut barra = Barra { rect, rotulos: Vec::new() };
    if rect.vacio() {
        return barra;
    }
    let e = estilo.escala;
    let alto = rect.alto - 6;
    let y = rect.y + 3;
    let rotulo = |texto: String, clic: Option<Clic>, clase: Clase, icono: Icono| {
        let ancho = if icono != Icono::Ninguno { alto + 4 } else { ancho_texto(&texto, e) + 12 };
        Rotulo { rect: Rect::nuevo(0, y, ancho.max(if clic.is_some() { alto } else { 0 }), alto), texto, clic, clase, icono }
    };
    let parte = |p: Parte, en: &mut Vec<Rotulo>| match p {
        Parte::Espacios => {
            for i in 0..estilo.espacios {
                let ocupado = datos.ocupados & 1 << i != 0;
                let clase = if i == datos.actual {
                    Clase::Activo
                } else if ocupado {
                    Clase::Texto
                } else {
                    Clase::Tenue
                };
                en.push(rotulo(format!("{}", i + 1), Some(Clic::Espacio(i)), clase, Icono::Ninguno));
            }
        }
        Parte::Estado => {
            if let Some((memoria, cpu)) = datos.uso {
                en.push(rotulo(format!("mem {}%  cpu {}%", memoria, cpu), None, Clase::Tenue, Icono::Ninguno));
            }
        }
        Parte::Reloj => {
            if let Some((h, m)) = datos.hora {
                en.push(rotulo(format!("{:02}:{:02}", h, m), None, Clase::Texto, Icono::Ninguno));
            }
        }
        Parte::Titulo => {}
    };

    // Lo de antes del título va a la izquierda y lo de después a la derecha;
    // los botones de programas y de salir, siempre, para quien usa el ratón.
    let corte = estilo.partes.iter().position(|p| *p == Parte::Titulo);
    let mut izquierda = alloc::vec![rotulo(String::new(), Some(Clic::Lanzador), Clase::Texto, Icono::Programas)];
    let mut derecha = Vec::new();
    if datos.levantado {
        derecha.push(rotulo(String::from("super"), None, Clase::Activo, Icono::Ninguno));
    }
    if let Some(t) = datos.bluetooth {
        derecha.push(rotulo(String::from(t), Some(Clic::Bluetooth), Clase::Texto, Icono::Ninguno));
    }
    for (i, p) in estilo.partes.iter().enumerate() {
        let va_izquierda = corte.map_or(*p == Parte::Espacios, |c| i < c);
        parte(*p, if va_izquierda { &mut izquierda } else { &mut derecha });
    }
    if let Some(w) = datos.wifi {
        derecha.push(rotulo(String::new(), Some(Clic::Wifi), Clase::Texto, Icono::Wifi(w)));
    }
    if let Some(m) = datos.movil {
        derecha.push(rotulo(String::from(m), Some(Clic::Movil), Clase::Texto, Icono::Ninguno));
    }
    derecha.push(rotulo(String::new(), Some(Clic::Menu), Clase::Texto, Icono::Apagar));

    let mut x = rect.x + HUECO / 2;
    for mut r in izquierda {
        r.rect.x = x;
        x += r.rect.ancho + 2;
        barra.rotulos.push(r);
    }
    let mut fin = rect.derecha() - HUECO / 2;
    for mut r in derecha.into_iter().rev() {
        fin -= r.rect.ancho;
        r.rect.x = fin;
        fin -= HUECO;
        barra.rotulos.push(r);
    }
    if corte.is_some() && !datos.titulo.is_empty() {
        let libre = Rect::nuevo(x + HUECO, y, fin - x - 2 * HUECO, alto);
        let ancho = (ancho_texto(datos.titulo, e) + 4).min(libre.ancho);
        if ancho > 0 {
            // Centrado en la pantalla si cabe; si no, en lo que sobra.
            let centro = rect.x + (rect.ancho - ancho) / 2;
            let tx = centro.clamp(libre.x, libre.derecha() - ancho);
            barra.rotulos.push(Rotulo {
                rect: Rect::nuevo(tx, y, ancho, alto),
                texto: String::from(datos.titulo),
                clic: None,
                clase: Clase::Texto,
                icono: Icono::Ninguno,
            });
        }
    }
    barra
}

impl Barra {
    pub fn golpe(&self, x: i32, y: i32) -> Option<Clic> {
        // Se llega a lo alto de toda la barra: en el borde de la pantalla se
        // apunta sin mirar.
        self.rotulos.iter().find(|r| Rect::nuevo(r.rect.x, self.rect.y, r.rect.ancho, self.rect.alto).contiene(x, y)).and_then(|r| r.clic)
    }

    pub fn pintar(&self, l: &mut Lienzo<'_>, estilo: &Estilo) {
        if self.rect.vacio() {
            return;
        }
        let e = estilo.escala;
        let radio = estilo.radio / 2;
        l.llenar(self.rect, estilo.fondo() & 0x00ff_ffff | 0xd800_0000);
        for r in &self.rotulos {
            if r.clase == Clase::Activo {
                l.redondo(r.rect, radio, estilo.acento());
            }
            let color = match r.clase {
                Clase::Activo => estilo.fondo(),
                Clase::Tenue => estilo.tenue(),
                Clase::Texto => estilo.texto(),
            };
            match r.icono {
                Icono::Ninguno => texto_centrado(l, r.rect, &r.texto, e, color),
                Icono::Programas => {
                    let (cx, cy) = (r.rect.x + r.rect.ancho / 2, r.rect.y + r.rect.alto / 2);
                    for i in -1..=1 {
                        l.redondo(Rect::nuevo(cx - 7 * e, cy + i * 5 * e - e, 14 * e, 2 * e), e, estilo.acento());
                    }
                }
                Icono::Wifi(senal) => {
                    let (cx, base) = (r.rect.x + r.rect.ancho / 2, r.rect.y + r.rect.alto / 2 + 7 * e);
                    let llenas = match senal {
                        Senal::Barras(n) => i32::from(n),
                        Senal::Problema => 4,
                        _ => 0,
                    };
                    for i in 0..4 {
                        let alto = (i + 1) * 3 * e + 2 * e;
                        let color = if i >= llenas {
                            estilo.tenue()
                        } else if senal == Senal::Problema {
                            estilo.error()
                        } else {
                            estilo.acento()
                        };
                        l.redondo(Rect::nuevo(cx - 8 * e + i * 4 * e, base - alto, 3 * e, alto), e, color);
                    }
                    if senal == Senal::SinTarjeta {
                        l.redondo(Rect::nuevo(cx - 9 * e, base - 7 * e, 18 * e, 2 * e), e, estilo.error());
                    }
                }
                Icono::Apagar => {
                    let (cx, cy) = (r.rect.x + r.rect.ancho / 2, r.rect.y + r.rect.alto / 2);
                    let n = 7 * e;
                    let aro = Rect::nuevo(cx - n, cy - n + e, 2 * n, 2 * n);
                    l.marco(aro, n, 2 * e, estilo.error());
                    l.llenar(Rect::nuevo(cx - 3 * e, aro.y - e, 6 * e, 5 * e), estilo.fondo());
                    l.redondo(Rect::nuevo(cx - e, cy - n - e, 2 * e, n + e), e, estilo.error());
                }
            }
        }
    }
}

fn texto_centrado(l: &mut Lienzo<'_>, r: Rect, texto: &str, escala: i32, color: u32) {
    let ancho = ancho_texto(texto, escala).min(r.ancho);
    l.renglon_de_texto(Rect::nuevo(r.x + (r.ancho - ancho) / 2, r.y, ancho, r.alto), texto, escala, color);
}

#[derive(Clone, Debug)]
pub struct Entrada {
    pub texto: String,
    pub accion: Accion,
    /// La distribución de Linux de donde viene: su sección del lanzador.
    pub distribucion: Option<String>,
}

/// Lo que ocupa una fila del menú.
enum Fila<'a> {
    Seccion(String),
    /// Con su posición dentro de las filtradas.
    Entrada(usize, &'a Entrada),
}

const GENERALES: &str = "Generales";

/// El título de una sección: el nombre con mayúscula inicial.
fn seccion(distribucion: Option<&str>) -> String {
    let mut letras = distribucion.unwrap_or(GENERALES).chars();
    letras.next().map(|c| c.to_uppercase().chain(letras).collect()).unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct Menu {
    titulo: &'static str,
    /// Lo que se escribe filtra la lista.
    pub filtrable: bool,
    entradas: Vec<Entrada>,
    pub filtro: String,
    /// Posición dentro de las filtradas.
    pub elegida: usize,
    /// La primera fila a la vista, contando los títulos de sección.
    primera: usize,
    pub rect: Rect,
    filas: usize,
    alto_fila: i32,
    cabecera: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GolpeMenu {
    Fuera,
    Dentro,
    Entrada(usize),
}

impl Menu {
    pub fn nuevo(estilo: &Estilo, pantalla: Rect, titulo: &'static str, entradas: Vec<Entrada>, filtrable: bool) -> Menu {
        let e = estilo.escala;
        let alto_fila = alto_texto(e) + 12;
        let cabecera = if filtrable { 2 * alto_fila } else { alto_fila } + 8;
        let cabe = ((pantalla.alto * 3 / 4 - cabecera) / alto_fila).max(1) as usize;
        // Las entradas van juntas por sección, así que hay un título por cambio.
        let secciones = if filtrable { entradas.chunk_by(|a, b| a.distribucion == b.distribucion).count() } else { 0 };
        let filas = (entradas.len() + secciones).min(cabe.min(14));
        let largo = entradas.iter().map(|x| ancho_texto(&x.texto, e)).max().unwrap_or(0);
        let ancho = (largo + 80).max(360 * e).min(pantalla.ancho);
        let alto = cabecera + filas as i32 * alto_fila + 12;
        let rect = Rect::nuevo(pantalla.x + (pantalla.ancho - ancho) / 2, pantalla.y + (pantalla.alto - alto) / 3, ancho, alto);
        Menu { titulo, filtrable, entradas, filtro: String::new(), elegida: 0, primera: 0, rect, filas, alto_fila, cabecera }
    }

    /// Agrega entradas, cada una en su sección (las generales primero), sin perder
    /// lo escrito ni lo elegido.
    pub fn agregar(&mut self, estilo: &Estilo, pantalla: Rect, nuevas: Vec<Entrada>) {
        let elegida = self.accion(self.elegida);
        let mut entradas = core::mem::take(&mut self.entradas);
        entradas.extend(nuevas);
        entradas.sort_by(|a, b| a.distribucion.cmp(&b.distribucion));
        let filtro = core::mem::take(&mut self.filtro);
        *self = Menu { filtro, ..Menu::nuevo(estilo, pantalla, self.titulo, entradas, self.filtrable) };
        if let Some(i) = elegida.and_then(|t| self.filtradas().iter().position(|x| x.accion == t)) {
            self.elegida = i;
            self.mover(0);
        }
    }

    pub fn filtradas(&self) -> Vec<&Entrada> {
        let f = self.filtro.to_lowercase();
        let coincide = |t: &str| t.to_lowercase().contains(&f);
        self.entradas.iter().filter(|x| coincide(&x.texto) || x.distribucion.as_deref().is_some_and(coincide)).collect()
    }

    /// Las filtradas con el título de cada sección que tenga alguna.
    fn renglones(&self) -> Vec<Fila<'_>> {
        let mut filas = Vec::new();
        let mut anterior = None;
        for (i, x) in self.filtradas().into_iter().enumerate() {
            if self.filtrable && anterior != Some(&x.distribucion) {
                filas.push(Fila::Seccion(seccion(x.distribucion.as_deref())));
                anterior = Some(&x.distribucion);
            }
            filas.push(Fila::Entrada(i, x));
        }
        filas
    }

    pub fn accion(&self, i: usize) -> Option<Accion> {
        self.filtradas().get(i).map(|x| x.accion.clone())
    }

    pub fn mover(&mut self, pasos: i32) {
        let n = self.filtradas().len() as i32;
        if n == 0 {
            return;
        }
        self.elegida = (self.elegida as i32 + pasos).rem_euclid(n) as usize;
        let filas = self.renglones();
        let fila = filas.iter().position(|f| matches!(f, Fila::Entrada(i, _) if *i == self.elegida)).unwrap_or(0);
        // Al subir a la primera de una sección se ve también su título.
        let desde = if fila > 0 && matches!(filas[fila - 1], Fila::Seccion(_)) { fila - 1 } else { fila };
        self.primera = self.primera.min(desde).max((fila + 1).saturating_sub(self.filas));
    }

    pub fn escribir(&mut self, c: char) {
        if self.filtrable && self.filtro.chars().count() < 32 {
            self.filtro.push(c);
            (self.elegida, self.primera) = (0, 0);
        }
    }

    pub fn borrar(&mut self) {
        self.filtro.pop();
        (self.elegida, self.primera) = (0, 0);
    }

    fn fila(&self, i: usize) -> Rect {
        Rect::nuevo(self.rect.x + 8, self.rect.y + self.cabecera + i as i32 * self.alto_fila, self.rect.ancho - 16, self.alto_fila)
    }

    pub fn golpe(&self, x: i32, y: i32) -> GolpeMenu {
        if !self.rect.contiene(x, y) {
            return GolpeMenu::Fuera;
        }
        let filas = self.renglones();
        let golpeada = filas.iter().skip(self.primera).take(self.filas).enumerate().find(|(i, _)| self.fila(*i).contiene(x, y));
        match golpeada {
            Some((_, Fila::Entrada(i, _))) => GolpeMenu::Entrada(*i),
            _ => GolpeMenu::Dentro,
        }
    }

    pub fn pintar(&self, l: &mut Lienzo<'_>, estilo: &Estilo) {
        let e = estilo.escala;
        let r = self.rect;
        let radio = estilo.radio;
        let alfa = if estilo.desenfoque { 0xe000_0000 } else { 0xf800_0000 };
        l.redondo(r, radio, estilo.fondo() & 0x00ff_ffff | alfa);
        l.marco_degradado(r, radio, estilo.borde.max(1), estilo.borde_activo, estilo.borde_activo_2);
        let titulo = Rect::nuevo(r.x + 16, r.y + 4, r.ancho - 32, self.alto_fila);
        l.renglon_de_texto(titulo, self.titulo, e, estilo.acento());
        if self.filtrable {
            let campo = Rect::nuevo(r.x + 8, r.y + 4 + self.alto_fila, r.ancho - 16, self.alto_fila);
            l.redondo(campo, radio / 2, estilo.realce());
            let dentro = campo.encoger(8);
            let texto = Rect::nuevo(dentro.x, campo.y, dentro.ancho, campo.alto);
            if self.filtro.is_empty() {
                l.renglon_de_texto(texto, "escriba para buscar", e, estilo.tenue());
            } else {
                l.renglon_de_texto(texto, &self.filtro, e, estilo.texto());
            }
        }
        let filas = self.renglones();
        for (lugar, fila) in filas.iter().skip(self.primera).take(self.filas).enumerate() {
            let f = self.fila(lugar);
            let texto = Rect::nuevo(f.x + 10, f.y, f.ancho - 20, f.alto);
            let (i, entrada) = match fila {
                Fila::Entrada(i, entrada) => (*i, *entrada),
                Fila::Seccion(nombre) => {
                    l.renglon_de_texto(texto, nombre, e, estilo.tenue());
                    l.poner(Rect::nuevo(f.x + 4, f.y + f.alto - 2, f.ancho - 8, 1), estilo.tenue());
                    continue;
                }
            };
            let elegida = i == self.elegida;
            if elegida {
                l.redondo(f, radio / 2, estilo.realce());
            }
            l.renglon_de_texto(texto, &entrada.texto, e, if elegida { estilo.acento() } else { estilo.texto() });
        }
        if filas.is_empty() {
            let f = self.fila(0);
            l.renglon_de_texto(Rect::nuevo(f.x + 10, f.y, f.ancho - 20, f.alto), "nada coincide", e, estilo.tenue());
        }
    }
}

/// Cuánto queda un aviso a la vista.
pub const DURA_AVISO_NS: u64 = 6_000_000_000;
/// Avisos a la vez.
const MAXIMO_AVISOS: usize = 4;

#[derive(Clone, Debug)]
pub struct Aviso {
    pub titulo: String,
    lineas: Vec<String>,
    pub vence: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Avisos {
    pub lista: Vec<Aviso>,
}

/// Columnas de texto de un aviso.
const COLUMNAS: usize = 44;

/// Parte un texto en renglones de `columnas` por las palabras.
pub fn partir(texto: &str, columnas: usize, maximo: usize) -> Vec<String> {
    let mut lineas: Vec<String> = Vec::new();
    for parrafo in texto.lines() {
        let mut linea = String::new();
        for palabra in parrafo.split_whitespace() {
            let mut resto: Vec<char> = palabra.chars().collect();
            while !resto.is_empty() {
                let ocupado = linea.chars().count();
                let hueco = usize::from(ocupado > 0);
                if ocupado + hueco + resto.len() <= columnas {
                    linea.extend(core::iter::repeat_n(' ', hueco));
                    linea.extend(resto.drain(..));
                } else if ocupado > 0 {
                    lineas.push(core::mem::take(&mut linea));
                } else {
                    linea.extend(resto.drain(..columnas.min(resto.len())));
                }
                if lineas.len() >= maximo {
                    return lineas;
                }
            }
        }
        if !linea.is_empty() {
            lineas.push(linea);
        }
        if lineas.len() >= maximo {
            break;
        }
    }
    lineas.truncate(maximo);
    lineas
}

impl Avisos {
    pub fn poner(&mut self, titulo: &str, cuerpo: &str, ahora: u64) {
        if self.lista.len() >= MAXIMO_AVISOS {
            self.lista.remove(0);
        }
        let titulo = titulo.chars().take(COLUMNAS).collect();
        self.lista.push(Aviso { titulo, lineas: partir(cuerpo, COLUMNAS, 6), vence: ahora + DURA_AVISO_NS });
    }

    /// Quita los vencidos; `true` si quitó alguno.
    pub fn caducar(&mut self, ahora: u64) -> bool {
        let antes = self.lista.len();
        self.lista.retain(|a| a.vence > ahora);
        antes != self.lista.len()
    }

    pub fn rects(&self, estilo: &Estilo, area: Rect) -> Vec<Rect> {
        let e = estilo.escala;
        let ancho = (ancho_texto("m", e) * COLUMNAS as i32 + 28).min(area.ancho);
        let mut y = area.y;
        self.lista
            .iter()
            .map(|a| {
                let alto = (alto_texto(e) + 2) * (1 + a.lineas.len() as i32) + 18;
                let r = Rect::nuevo(area.derecha() - ancho, y, ancho, alto);
                y += alto + 8;
                r
            })
            .collect()
    }

    pub fn pintar(&self, l: &mut Lienzo<'_>, estilo: &Estilo, area: Rect) {
        let e = estilo.escala;
        for (a, r) in self.lista.iter().zip(self.rects(estilo, area)) {
            l.redondo(r, estilo.radio, estilo.fondo() & 0x00ff_ffff | 0xf000_0000);
            l.marco(r, estilo.radio, estilo.borde.max(1), estilo.acento());
            let renglon = |i: i32| Rect::nuevo(r.x + 14, r.y + 8 + i * (alto_texto(e) + 2), r.ancho - 28, alto_texto(e));
            l.renglon_de_texto(renglon(0), &a.titulo, e, estilo.acento());
            for (i, linea) in a.lineas.iter().enumerate() {
                l.renglon_de_texto(renglon(i as i32 + 1), linea, e, estilo.texto());
            }
        }
    }
}

/// La ventana de candidatas: abajo y al centro, lo que se compone y una
/// candidata por renglón, numeradas como se eligen.
pub fn pintar_candidatas(l: &mut Lienzo<'_>, estilo: &Estilo, area: Rect, panel: &teclado::Panel) {
    let e = estilo.escala;
    let paso = alto_texto(e) + 4;
    let titulo = format!("{}  {}", panel.metodo, panel.preedicion);
    let renglones: Vec<String> = panel.candidatas.iter().enumerate().map(|(i, c)| format!("{}. {}", i + 1, c)).collect();
    let ancho = renglones.iter().chain([&titulo]).map(|t| ancho_texto(t, e)).max().unwrap_or(0) + 28;
    let ancho = ancho.max(160 * e).min(area.ancho);
    let alto = paso * (renglones.len() as i32 + 1) + 16;
    let r = Rect::nuevo(area.x + (area.ancho - ancho) / 2, (area.abajo() - alto - 16).max(area.y), ancho, alto);
    l.redondo(r, estilo.radio, estilo.fondo() & 0x00ff_ffff | 0xf800_0000);
    l.marco(r, estilo.radio, estilo.borde.max(1), estilo.acento());
    let renglon = |i: i32| Rect::nuevo(r.x + 14, r.y + 8 + i * paso, r.ancho - 28, alto_texto(e));
    l.renglon_de_texto(renglon(0), &titulo, e, estilo.acento());
    for (i, texto) in renglones.iter().enumerate() {
        let caja = renglon(i as i32 + 1);
        if i == panel.elegida {
            l.marco(Rect::nuevo(caja.x - 4, caja.y - 2, caja.ancho + 8, paso), 0, 1, estilo.acento());
        }
        l.renglon_de_texto(caja, texto, e, estilo.texto());
    }
}
