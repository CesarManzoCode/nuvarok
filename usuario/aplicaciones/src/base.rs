//! La ventana y su memoria compartida. Cada programa describe lo que se ve
//! como una lista de piezas; solo se redibuja y presenta lo que cambió. Aquí
//! está además lo que la configuración da a todos los programas: su aspecto, sus
//! opciones y sus atajos, al momento y sin cerrarse.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use aspecto::Recursos;
use biblioteca as nv;
use dibujo::rejilla::{Celda, pintar_celda};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;
use entorno::configuracion::Cambios;
use entorno::sesion::Sesion;
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, Suceso, Tema, Ventana};
use nv::interfaz::{Instante, mapeo, modo_espera, senales};
use nv::{Error, Memoria, Puerto};

use crate::controles::Clic;
use crate::estilos::{Control, Estado, Estilo, Estilos};

/// Los programas con ventana, como se nombran en `[programa.NOMBRE]`.
pub const PROGRAMAS: [&str; 13] = [
    "terminal",
    "archivos",
    "editor",
    "monitor",
    "pantallas",
    "wifi",
    "modem",
    "impresoras",
    "bluetooth",
    "huellas",
    "camara",
    "raid",
    "distribuciones",
];

/// La sesión del proceso, para que `App::nueva` la alcance.
static SESION: AtomicPtr<Sesion> = AtomicPtr::new(core::ptr::null_mut());
static PROGRAMA: AtomicUsize = AtomicUsize::new(0);

/// Se llama una vez, antes de abrir la ventana, con la sesión que vive todo el
/// programa.
pub fn preparar(s: &'static Sesion, programa: &str) {
    PROGRAMA.store(PROGRAMAS.iter().position(|p| *p == programa).unwrap_or(0), Ordering::Relaxed);
    SESION.store(core::ptr::from_ref(s).cast_mut(), Ordering::Relaxed);
}

/// Un estilo dentro de una pieza: es la misma si es el mismo.
#[derive(Clone)]
pub struct Hecha(pub Rc<Estilo>);

impl PartialEq for Hecha {
    fn eq(&self, o: &Hecha) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }
}

#[derive(Clone, PartialEq)]
pub enum Pieza {
    /// El color tal cual, sin esquinas.
    Fondo(u32),
    Redondo { radio: i32, color: u32 },
    Marco { radio: i32, grueso: i32, color: u32 },
    /// Un renglón centrado en vertical, con `…` si no cabe.
    Texto { texto: String, color: u32 },
    /// Celdas de ancho fijo: carácter, frente y fondo.
    Celdas(Vec<(char, u32, u32)>),
    /// Un renglón de una terminal. Un fondo 0 no se pinta.
    Terminal(Vec<Celda>),
    /// Una imagen, estirada al rectángulo.
    Imagen(Imagen),
    /// Una caja con todo su aspecto.
    Caja(Hecha),
    /// Texto con la letra, la alineación y los adornos de su caja.
    Letrero { texto: String, estilo: Hecha },
}

/// Píxeles B G R X de `ancho` por `alto`, sin relleno entre líneas.
#[derive(Clone)]
pub struct Imagen {
    pub ancho: u32,
    pub alto: u32,
    /// Cambia con cada imagen distinta: es lo que se compara.
    pub serie: u64,
    pub pixeles: Rc<Vec<u32>>,
}

impl PartialEq for Imagen {
    fn eq(&self, o: &Imagen) -> bool {
        (self.serie, self.ancho, self.alto) == (o.serie, o.ancho, o.alto)
    }
}

impl Imagen {
    /// El mayor rectángulo con sus proporciones centrado en `area`.
    pub fn caber(&self, area: Rect) -> Rect {
        let (w, h) = (i64::from(self.ancho.max(1)), i64::from(self.alto.max(1)));
        let (maximo_w, maximo_h) = (i64::from(area.ancho.max(0)), i64::from(area.alto.max(0)));
        let (ancho, alto) =
            if maximo_w * h <= maximo_h * w { (maximo_w, maximo_w * h / w) } else { (maximo_h * w / h, maximo_h) };
        let (ancho, alto) = (ancho as i32, alto as i32);
        Rect::nuevo(area.x + (area.ancho - ancho) / 2, area.y + (area.alto - alto) / 2, ancho, alto)
    }
}

/// Lo que se ve, de abajo hacia arriba.
pub struct Escena {
    pub ancho: i32,
    pub alto: i32,
    pub tema: Tema,
    /// Escala entera, para quien solo entiende enteros.
    pub e: i32,
    /// Escala en centésimas (100 = 1).
    pub escala: i32,
    pub estilos: Rc<Estilos>,
    /// Dónde está el puntero, si está sobre la ventana.
    pub puntero: Option<(i32, i32)>,
    pub apretado: bool,
    /// Lo que dice el botón que se señala.
    emergente: Option<(Rect, String)>,
    piezas: Vec<(Rect, Pieza)>,
}

impl Escena {
    pub fn poner(&mut self, r: Rect, pieza: Pieza) {
        if !r.vacio() {
            self.piezas.push((r, pieza));
        }
    }

    pub fn fondo(&mut self, r: Rect, color: u32) {
        self.poner(r, Pieza::Fondo(color));
    }

    pub fn redondo(&mut self, r: Rect, color: u32) {
        self.poner(r, Pieza::Redondo { radio: self.tema.radio as i32, color });
    }

    pub fn marco(&mut self, r: Rect, color: u32) {
        self.poner(r, Pieza::Marco { radio: self.tema.radio as i32, grueso: self.e, color });
    }

    /// Texto suelto con la letra del programa.
    pub fn texto(&mut self, r: Rect, texto: impl Into<String>, color: u32) {
        let texto = texto.into();
        if !texto.is_empty() {
            self.poner(r, Pieza::Texto { texto, color });
        }
    }

    /// La caja de un control en `r`.
    pub fn caja(&mut self, r: Rect, estilo: &Rc<Estilo>) {
        match estilo.sencilla {
            Some(s) => {
                if s.fondo >> 24 != 0 {
                    if s.radio == 0 {
                        self.poner(r, Pieza::Fondo(s.fondo));
                    } else {
                        self.poner(r, Pieza::Redondo { radio: s.radio, color: s.fondo });
                    }
                }
                if s.borde >> 24 != 0 && s.grueso > 0 {
                    self.poner(r, Pieza::Marco { radio: s.radio, grueso: s.grueso, color: s.borde });
                }
            }
            None => self.poner(r, Pieza::Caja(Hecha(estilo.clone()))),
        }
    }

    /// Texto de un control dentro de `r`.
    pub fn letrero(&mut self, r: Rect, texto: impl Into<String>, estilo: &Rc<Estilo>) {
        let texto = texto.into();
        if texto.is_empty() {
            return;
        }
        if estilo.puntos && self.estilos.texto.puntos {
            self.poner(estilo.caja.dentro(r), Pieza::Texto { texto, color: estilo.color });
        } else {
            self.poner(r, Pieza::Letrero { texto, estilo: Hecha(estilo.clone()) });
        }
    }

    pub fn estilo(&self, control: Control, estados: &[Estado]) -> Rc<Estilo> {
        self.estilos.de(control, estados)
    }

    /// El estilo que toca a algo en `r` según el puntero y lo que sea.
    pub fn estilo_en(&self, control: Control, r: Rect, otros: &[Estado]) -> Rc<Estilo> {
        let encima = self.puntero.is_some_and(|(x, y)| r.contiene(x, y));
        let mut estados = Vec::with_capacity(otros.len() + 2);
        if otros.contains(&Estado::Apagado) {
            estados.push(Estado::Apagado);
        } else if encima {
            if self.apretado {
                estados.push(Estado::Apretado);
            }
            estados.push(Estado::Encima);
        }
        estados.extend_from_slice(otros);
        self.estilos.de(control, &estados)
    }

    /// Puntos de la configuración en píxeles.
    pub fn px(&self, n: i32) -> i32 {
        (i64::from(n) * i64::from(self.escala) / 100) as i32
    }

    /// Ancho de un carácter.
    pub fn em(&self) -> i32 {
        self.estilos.texto.letra.borrow().avance_celda().max(1)
    }

    /// Alto de una celda de texto.
    pub fn celda(&self) -> i32 {
        self.estilos.texto.letra.borrow().alto().max(1)
    }

    /// Alto de un renglón de texto con su aire.
    pub fn renglon(&self) -> i32 {
        self.px(20).max(self.celda() + self.px(4))
    }

    /// Alto de un renglón de lista (`[fila] alto`).
    pub fn alto_fila(&self) -> i32 {
        let c = &self.estilos.de(Control::Fila, &[]).caja;
        c.alto.filter(|a| *a > 0).unwrap_or_else(|| self.renglon())
    }

    pub fn medir(&self, texto: &str) -> i32 {
        self.estilos.texto.letra.borrow_mut().medir(texto)
    }

    /// Lo que dirá el texto emergente de `r` si el puntero está encima.
    pub fn explicar(&mut self, r: Rect, texto: &str) {
        if self.estilos.emergentes && self.puntero.is_some_and(|(x, y)| r.contiene(x, y)) && !texto.is_empty() {
            self.emergente = Some((r, String::from(texto)));
        }
    }

    /// El texto emergente va encima de todo.
    fn cerrar(&mut self) {
        let Some((de, texto)) = self.emergente.take() else { return };
        let e = self.estilos.de(Control::Emergente, &[]);
        let em = self.em();
        let (ancho, alto) = (self.medir(&texto) + 2 * em, self.renglon() + self.px(4));
        let x = de.x.min(self.ancho - ancho).max(0);
        let y = if de.abajo() + alto <= self.alto { de.abajo() + self.px(2) } else { de.y - alto - self.px(2) };
        let r = Rect::nuevo(x, y.max(0), ancho, alto);
        self.caja(r, &e);
        self.letrero(Rect::nuevo(r.x + em, r.y, r.ancho - 2 * em, r.alto), texto, &e);
    }
}

struct Superficie {
    memoria: Memoria,
    direccion: usize,
    bytes: usize,
    ancho: u32,
    alto: u32,
}

impl Superficie {
    fn nueva(ancho: u32, alto: u32) -> Result<Superficie, Error> {
        let bytes = (ancho as usize).checked_mul(alto as usize).and_then(|n| n.checked_mul(4)).ok_or(Error::FueraDeRango)?;
        let bytes = bytes.max(4).next_multiple_of(nv::memoria::TAMANO_PAGINA);
        let bruta = nv::llamada::memoria_crear(bytes as u64, 0)?;
        // SEGURIDAD: la manija la acaba de crear el núcleo para este proceso.
        let memoria = unsafe { Memoria::desde_bruto(bruta) };
        let direccion = nv::memoria::mapear(&memoria, 0, bytes, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Superficie { memoria, direccion, bytes, ancho, alto })
    }

    fn pixeles(&mut self) -> &mut [u32] {
        // SEGURIDAD: el mapeo es propio, alineado a página, de al menos
        // `ancho * alto * 4` bytes y vive lo que `self`. El escritorio solo lo
        // lee mientras este programa espera la respuesta de `PRESENTAR`.
        unsafe { core::slice::from_raw_parts_mut(self.direccion as *mut u32, self.ancho as usize * self.alto as usize) }
    }
}

impl Drop for Superficie {
    fn drop(&mut self) {
        // SEGURIDAD: solo `pixeles` presta el mapeo y ese préstamo ya terminó.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.bytes) };
    }
}

/// Sin conexión con los archivos solo está la letra de puntos.
struct SinArchivos;

impl letras::Lector for SinArchivos {
    fn listar(&self, _carpeta: &str) -> Vec<String> {
        Vec::new()
    }

    fn leer(&self, _ruta: &str) -> Option<Vec<u8>> {
        None
    }
}

const PUERTO_VENTANA: u64 = 1;
const PUERTO_CAMBIOS: u64 = 2;

pub struct App {
    pub esc: Escritorio,
    pub v: Ventana,
    pub tema: Tema,
    pub foco: bool,
    /// Lo que rige, al día con cada cambio.
    pub ajustes: Ajustes,
    pub recursos: Recursos,
    /// El de `[programa.NOMBRE]`.
    pub programa: &'static str,
    pub estilos: Rc<Estilos>,
    puntero: Option<(i32, i32)>,
    apretado: bool,
    sesion: Option<&'static Sesion>,
    cambios: Option<Cambios>,
    puerto: Option<Puerto>,
    superficie: Option<Superficie>,
    /// El escritorio todavía no tiene la memoria actual.
    nueva: bool,
    anterior: Vec<(Rect, Pieza)>,
    repintar: bool,
    titulo: String,
    dicho: bool,
}

fn tema_de(esc: &Escritorio) -> Tema {
    match esc.tema() {
        Ok(t) => t,
        Err(f) => {
            nv::eprintln!("aplicaciones: sin el tema del escritorio ({}): van los colores de fábrica", f);
            Tema {
                fondo: 0xff1a_1b26,
                texto: 0xffc0_caf5,
                tenue: 0xff56_5f89,
                acento: 0xff7a_a2f7,
                realce: 0xff28_3457,
                error: 0xfff7_768e,
                escala: 1,
                radio: 12,
            }
        }
    }
}

/// El tema con los colores que `[programa]` cambie, y la escala en centésimas.
fn vestir(mut t: Tema, a: &Ajustes, programa: &str) -> (Tema, i32) {
    let o = a.objeto("programa", programa, "");
    t.fondo = o.color("fondo", t.fondo);
    t.texto = o.color("color", t.texto);
    t.tenue = o.color("tenue", t.tenue);
    t.acento = o.color("acento", t.acento);
    t.realce = o.color("realce", t.realce);
    t.error = o.color("error", t.error);
    let escala = o.milesimas("aumento", i64::from(t.escala.clamp(1, 4)) * 1000) / 10;
    let escala = escala.clamp(100, 400) as i32;
    t.escala = (escala as u32).div_ceil(100);
    (t, escala)
}

/// La combinación como se escribe en `[atajos_de.PROGRAMA]`.
pub fn combinacion(t: &Tecla) -> Option<String> {
    let nombre: String = match t.codigo {
        _ if t.es_entrar() => "enter".into(),
        tecla::TABULADOR => "tab".into(),
        0x2c => "espacio".into(),
        tecla::ESCAPE => "escape".into(),
        tecla::RETROCESO => "retroceso".into(),
        tecla::SUPRIMIR => "suprimir".into(),
        tecla::INSERTAR => "insertar".into(),
        tecla::INICIO => "inicio".into(),
        tecla::FIN => "fin".into(),
        tecla::RE_PAG => "repag".into(),
        tecla::AV_PAG => "avpag".into(),
        tecla::IZQUIERDA => "izquierda".into(),
        tecla::DERECHA => "derecha".into(),
        tecla::ARRIBA => "arriba".into(),
        tecla::ABAJO => "abajo".into(),
        0x46 => "imprimir".into(),
        c @ 0x3a..=0x45 => format!("f{}", c - 0x39),
        c @ 0x1e..=0x27 => format!("{}", (c - 0x1d) % 10),
        _ => match t.caracter? {
            '+' => "mas".into(),
            '-' => "menos".into(),
            ',' => "coma".into(),
            '.' => "punto".into(),
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase().into(),
            _ => return None,
        },
    };
    let mut s = String::new();
    for (si, m) in [(t.superior, "super+"), (t.ctrl, "ctrl+"), (t.alt, "alt+"), (t.mayus, "mayus+")] {
        if si {
            s.push_str(m);
        }
    }
    s.push_str(&nombre);
    Some(s)
}

impl App {
    pub fn nueva(esc: Escritorio, titulo: &str, ancho: u32, alto: u32) -> Result<App, String> {
        // SEGURIDAD: `preparar` guardó una referencia que vive todo el programa,
        // que corre en un solo hilo.
        let sesion: Option<&'static Sesion> = unsafe { SESION.load(Ordering::Relaxed).as_ref() };
        let programa = PROGRAMAS.get(PROGRAMA.load(Ordering::Relaxed)).copied().unwrap_or("terminal");
        let ajustes = sesion.map(|s| Ajustes::leer(&s.configuracion)).and_then(|r| match r {
            Ok(a) => Some(a),
            Err(f) => {
                nv::eprintln!("aplicaciones: sin la configuración; valores de fábrica: {}", f);
                None
            }
        });
        let ajustes = ajustes.unwrap_or_default();
        let abiertos = sesion.map(aspecto::abrir_recursos);
        let mut recursos = match abiertos {
            Some(Ok(r)) => r,
            _ => {
                nv::eprintln!("aplicaciones: sin acceso a los archivos: solo la letra de puntos y sin imágenes");
                Recursos::nuevo(letras::Coleccion::nueva(Box::new(SinArchivos)), Box::new(SinArchivos))
            }
        };
        recursos.cargar(&ajustes);
        let (tema, escala) = vestir(tema_de(&esc), &ajustes, programa);
        let estilos = Rc::new(Estilos::nuevos(programa, &ajustes, &tema, escala, &mut recursos));
        let o = ajustes.objeto("programa", programa, "");
        let inicial = |clave: &str, fabrica: u32| {
            let n = o.entero(clave, 0).clamp(0, 16384) as u32;
            let n = if n == 0 { fabrica } else { n };
            (u64::from(n) * escala as u64 / 100) as u32
        };
        let (ancho, alto) = (inicial("ancho_inicial", ancho), inicial("alto_inicial", alto));
        let v = esc.crear(titulo, ancho, alto, 0).map_err(|f| format!("no se pudo crear la ventana: {}", f))?;
        let cambios = sesion.and_then(|s| match s.configuracion.suscribir() {
            Ok(c) => Some(c),
            Err(f) => {
                nv::eprintln!("aplicaciones: sin avisos de la configuración: {}", f);
                None
            }
        });
        let puerto = cambios.as_ref().and_then(|c| {
            let p = Puerto::crear().ok()?;
            let cuando = senales::LEGIBLE | senales::PAR_CERRADO;
            p.observar(v.sucesos.manija(), PUERTO_VENTANA, cuando, modo_espera::NIVEL).ok()?;
            p.observar(c.0.manija(), PUERTO_CAMBIOS, cuando, modo_espera::NIVEL).ok()?;
            Some(p)
        });
        Ok(App {
            esc,
            v,
            tema,
            foco: true,
            ajustes,
            recursos,
            programa,
            estilos,
            puntero: None,
            apretado: false,
            sesion,
            cambios,
            puerto,
            superficie: None,
            nueva: true,
            anterior: Vec::new(),
            repintar: true,
            titulo: String::from(titulo),
            dicho: false,
        })
    }

    /// Vuelve a leer lo que rige y lo viste todo de nuevo.
    fn recargar(&mut self) {
        if let Some(s) = self.sesion {
            match Ajustes::leer(&s.configuracion) {
                Ok(a) => self.ajustes = a,
                Err(f) => nv::eprintln!("aplicaciones: la configuración no se pudo leer: {}", f),
            }
        }
        self.recursos.cargar(&self.ajustes);
        let (tema, escala) = vestir(tema_de(&self.esc), &self.ajustes, self.programa);
        self.tema = tema;
        self.estilos = Rc::new(Estilos::nuevos(self.programa, &self.ajustes, &tema, escala, &mut self.recursos));
        for p in self.recursos.problemas() {
            nv::eprintln!("aplicaciones: {}", p);
        }
        self.repintar = true;
    }

    /// Para quien espera con su propio puerto: que también lo despierte un
    /// cambio de la configuración.
    pub fn observar(&self, puerto: &Puerto, clave: u64) -> Result<(), Error> {
        match &self.cambios {
            Some(c) => puerto.observar(c.0.manija(), clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL),
            None => Ok(()),
        }
    }

    pub fn escena(&self) -> Escena {
        let (ancho, alto) = (self.v.ancho as i32, self.v.alto as i32);
        let mut escena = Escena {
            ancho,
            alto,
            tema: self.tema,
            e: self.tema.escala.clamp(1, 4) as i32,
            escala: self.estilos.escala,
            estilos: self.estilos.clone(),
            puntero: self.puntero,
            apretado: self.apretado,
            emergente: None,
            piezas: Vec::new(),
        };
        let todo = Rect::nuevo(0, 0, ancho, alto);
        match self.estilos.ventana.sencilla {
            Some(s) if s.radio == 0 && s.borde == 0 => escena.fondo(todo, s.fondo),
            _ => escena.poner(todo, Pieza::Caja(Hecha(self.estilos.ventana.clone()))),
        }
        escena
    }

    pub fn titular(&mut self, titulo: String) {
        if titulo != self.titulo {
            if let Err(f) = self.esc.titulo(&self.v, &titulo) {
                nv::eprintln!("aplicaciones: el título no se pudo poner: {}", f);
            }
            self.titulo = titulo;
        }
    }

    // Las opciones de `[programa]` y `[programa.NOMBRE]`.

    /// `None` si no está escrita.
    pub fn opcion(&self, clave: &str) -> Option<&str> {
        self.ajustes.objeto("programa", self.programa, "").texto(clave).filter(|v| !v.is_empty())
    }

    pub fn si(&self, clave: &str, fabrica: bool) -> bool {
        self.ajustes.objeto("programa", self.programa, "").si(clave, fabrica)
    }

    pub fn entero(&self, clave: &str, fabrica: i64) -> i64 {
        self.opcion(clave).and_then(|v| v.parse().ok()).unwrap_or(fabrica)
    }

    /// Cada cuánto se actualiza, en milisegundos.
    pub fn cada(&self, fabrica: u64) -> nv::tiempo::Duracion {
        let n = self.entero("cada", 0).max(0) as u64;
        nv::tiempo::Duracion::desde_ms(if n == 0 { fabrica } else { n.clamp(100, 3_600_000) })
    }

    /// Las partes que se ven, en su orden: las de `partes`, o las del programa.
    pub fn partes(&self, fabrica: &[&'static str]) -> Vec<&'static str> {
        match self.opcion("partes") {
            None => fabrica.to_vec(),
            Some(v) => v.split(',').filter_map(|p| fabrica.iter().find(|f| **f == p.trim()).copied()).collect(),
        }
    }

    /// Los botones que se ven: `(acción, texto)` en el orden de `botones`.
    pub fn botones(&self, fabrica: &[(&'static str, &'static str)]) -> Vec<(&'static str, String)> {
        let dicho = |b: &(&'static str, &'static str)| (b.0, self.estilos.rotulo(b.1).into_owned());
        match self.opcion("botones") {
            None => fabrica.iter().map(dicho).collect(),
            Some(v) => v.split(',').filter_map(|p| fabrica.iter().find(|f| f.0 == p.trim()).map(dicho)).collect(),
        }
    }

    /// Las columnas que se ven: `(id, título, ancho en caracteres)`, 0 = lo que
    /// quede. Se escriben `nombre,tamano:12`.
    pub fn columnas(&self, fabrica: &[(&'static str, &'static str, i32)]) -> Vec<(&'static str, &'static str, i32)> {
        let Some(v) = self.opcion("columnas") else { return fabrica.to_vec() };
        v.split(',')
            .filter_map(|p| {
                let (id, ancho) = p.trim().split_once(':').map_or((p.trim(), None), |(i, a)| (i, a.parse::<i32>().ok()));
                let c = fabrica.iter().find(|f| f.0 == id)?;
                Some((c.0, c.1, ancho.map_or(c.2, |a| a.clamp(0, 200))))
            })
            .collect()
    }

    /// El orden de la lista: el campo y si va al revés (`-nombre`).
    pub fn orden<'a>(&'a self, fabrica: &'a str) -> (&'a str, bool) {
        let v = self.opcion("orden").unwrap_or(fabrica);
        v.strip_prefix('-').map_or((v, false), |r| (r, true))
    }

    /// Qué acción pide una tecla: lo de `[atajos_de.PROGRAMA]` manda sobre lo de
    /// fábrica; `nada` la quita.
    pub fn atajo(&self, t: &Tecla, fabrica: &[(&str, &str)]) -> Option<String> {
        let c = combinacion(t)?;
        if let Some(a) = self.ajustes.objeto("atajos_de", self.programa, "").texto(&c) {
            return (a != "nada").then(|| String::from(a));
        }
        fabrica.iter().find(|f| f.0 == c).map(|f| String::from(f.1))
    }

    /// El atajo que hoy lleva a una acción, para decirlo.
    pub fn tecla_de(&self, accion: &str, fabrica: &[(&str, &str)]) -> String {
        let o = self.ajustes.objeto("atajos_de", self.programa, "");
        fabrica
            .iter()
            .find(|f| f.1 == accion && o.texto(f.0).is_none_or(|a| a == accion))
            .map_or_else(String::new, |f| String::from(f.0))
    }

    /// Lo que hace un clic en una lista: `[clic, doble, derecho, medio]`.
    pub fn clic(&self, c: &Clic, fabrica: [&str; 4]) -> String {
        let (clave, n) = if c.derecho {
            ("clic_derecho", 2)
        } else if c.medio {
            ("clic_medio", 3)
        } else if c.doble {
            ("clic_doble", 1)
        } else {
            ("clic", 0)
        };
        String::from(self.opcion(clave).unwrap_or(fabrica[n]))
    }

    /// Si se pregunta antes de lo que se pierde.
    pub fn confirmar(&self) -> bool {
        self.si("confirmar", true)
    }

    /// Lo que todos hacen con un suceso de la ventana.
    pub fn seguir(&mut self, s: &Suceso) {
        match *s {
            Suceso::Tamano { ancho, alto } => (self.v.ancho, self.v.alto) = (ancho, alto),
            Suceso::Foco(si) => self.foco = si,
            Suceso::Tema => self.recargar(),
            Suceso::Raton { x, y, botones, .. } => {
                (self.puntero, self.apretado) = (Some((x, y)), botones & 1 != 0);
            }
            Suceso::Fuera => (self.puntero, self.apretado) = (None, false),
            _ => {}
        }
    }

    /// Si la configuración avisó de cambios desde la última vez.
    fn hubo_cambios(&mut self) -> bool {
        let mut hubo = false;
        while let Some(c) = &self.cambios {
            match c.leer() {
                Ok(_) => hubo = true,
                Err(Error::DebeEsperar) => break,
                Err(_) => {
                    if let Some(p) = &self.puerto {
                        let _ = p.cancelar_espera(PUERTO_CAMBIOS);
                    }
                    self.cambios = None;
                }
            }
        }
        hubo
    }

    /// Lo que ya llegó, sin esperar. `Err` si la ventana se perdió. Un cambio
    /// de la configuración llega como `Suceso::Tema`.
    pub fn pendientes(&mut self) -> Result<Vec<Suceso>, Error> {
        let mut lista = Vec::new();
        while lista.len() < 256 {
            match self.v.sucesos.leer() {
                Ok(m) => {
                    let s = Suceso::leer(&m.datos)?;
                    self.seguir(&s);
                    lista.push(s);
                }
                Err(Error::DebeEsperar) => break,
                Err(e) if lista.is_empty() => return Err(e),
                Err(_) => break,
            }
        }
        if self.hubo_cambios() && !lista.contains(&Suceso::Tema) {
            self.seguir(&Suceso::Tema);
            lista.push(Suceso::Tema);
        }
        Ok(lista)
    }

    /// Espera al menos un suceso hasta `plazo` (ninguno si vence).
    pub fn esperar(&mut self, plazo: Instante) -> Result<Vec<Suceso>, Error> {
        if let Some(p) = &self.puerto {
            return match p.esperar_uno(plazo) {
                Ok(_) | Err(Error::PlazoVencido) => self.pendientes(),
                Err(e) => Err(e),
            };
        }
        match self.v.esperar(plazo) {
            Ok(s) => {
                self.seguir(&s);
                let mut lista = vec![s];
                lista.extend(self.pendientes().unwrap_or_default());
                Ok(lista)
            }
            Err(Error::PlazoVencido) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub fn mostrar(&mut self, mut escena: Escena) {
        escena.cerrar();
        let (ancho, alto) = (escena.ancho.max(1) as u32, escena.alto.max(1) as u32);
        if self.superficie.as_ref().is_none_or(|s| (s.ancho, s.alto) != (ancho, alto)) {
            self.superficie = None;
            match Superficie::nueva(ancho, alto) {
                Ok(s) => self.superficie = Some(s),
                Err(e) => return self.decir(&format!("sin memoria para la ventana de {}×{}: {}", ancho, alto, e.nombre())),
            }
            (self.nueva, self.repintar) = (true, true);
        }
        let Some(superficie) = &mut self.superficie else { return };
        let todo = Rect::nuevo(0, 0, ancho as i32, alto as i32);
        let sucio = if self.repintar { todo } else { cambiado(&self.anterior, &escena.piezas).cruzar(&todo) };
        if sucio.vacio() {
            self.anterior = escena.piezas;
            return;
        }
        if let Some(mut l) = Lienzo::nuevo(superficie.pixeles(), ancho, alto, ancho as usize) {
            l.recortar(sucio);
            let pintor = Pintor { e: escena.e, estilos: &escena.estilos, recursos: &mut self.recursos };
            pintor.todo(&mut l, &escena.piezas, sucio);
        }
        let cambio = [sucio.x as u32, sucio.y as u32, sucio.ancho as u32, sucio.alto as u32];
        let memoria = self.nueva.then_some(&superficie.memoria);
        match self.esc.presentar(&self.v, memoria, ancho, alto, cambio) {
            Ok(()) => {
                (self.nueva, self.repintar) = (false, false);
                self.anterior = escena.piezas;
            }
            Err(f) => self.decir(&format!("el escritorio no presentó la ventana: {}", f)),
        }
    }

    fn decir(&mut self, texto: &str) {
        if !self.dicho {
            nv::eprintln!("aplicaciones: {}", texto);
            self.dicho = true;
        }
    }

    pub fn cerrar(self) {
        if let Err(f) = self.esc.cerrar(self.v) {
            nv::eprintln!("aplicaciones: al cerrar la ventana: {}", f);
        }
    }
}

/// Todo lo que pintar una pieza puede tocar.
fn alcance(p: &(Rect, Pieza)) -> Rect {
    match &p.1 {
        Pieza::Caja(h) => h.0.caja.alcance(p.0),
        _ => p.0,
    }
}

/// La zona que cubre las piezas que aparecieron o se fueron.
fn cambiado(antes: &[(Rect, Pieza)], ahora: &[(Rect, Pieza)]) -> Rect {
    let mut usada = vec![false; antes.len()];
    let mut sucio = Rect::default();
    for (i, p) in ahora.iter().enumerate() {
        let igual = (i.min(antes.len())..antes.len()).chain(0..i.min(antes.len())).find(|&j| !usada[j] && antes[j] == *p);
        match igual {
            Some(j) => usada[j] = true,
            None => sucio = sucio.unir(&alcance(p)),
        }
    }
    antes.iter().zip(usada).filter(|(_, u)| !u).fold(sucio, |s, (p, _)| s.unir(&alcance(p)))
}

struct Pintor<'a> {
    e: i32,
    estilos: &'a Estilos,
    recursos: &'a mut Recursos,
}

impl Pintor<'_> {
    fn todo(mut self, l: &mut Lienzo<'_>, piezas: &[(Rect, Pieza)], sucio: Rect) {
        for (i, p) in piezas.iter().enumerate() {
            let (r, pieza) = p;
            // La primera es el fondo de la ventana: se pone tal cual, sin
            // mezclar con lo del dibujo anterior.
            match (i, pieza) {
                (0, Pieza::Fondo(c)) => l.poner(*r, *c),
                (0, _) => {
                    l.poner(*r, 0);
                    self.pintar(l, *r, pieza, sucio);
                }
                _ if !alcance(p).cruzar(&sucio).vacio() => self.pintar(l, *r, pieza, sucio),
                _ => {}
            }
        }
    }

    fn pintar(&mut self, l: &mut Lienzo<'_>, r: Rect, pieza: &Pieza, sucio: Rect) {
        let texto_de = &self.estilos.texto;
        // Con la letra de puntos a escala entera se escribe como siempre.
        let puntos = texto_de.puntos.then(|| self.estilos.escala / 100);
        match pieza {
            Pieza::Fondo(c) => l.llenar(r, *c),
            Pieza::Redondo { radio, color } => l.redondo(r, *radio, *color),
            Pieza::Marco { radio, grueso, color } => l.marco(r, *radio, *grueso, *color),
            Pieza::Texto { texto, color } => match puntos {
                Some(e) => l.renglon_de_texto(r, texto, e, *color),
                None => renglon(l, r, texto, &mut texto_de.letra.borrow_mut(), *color),
            },
            Pieza::Celdas(celdas) => {
                let antes = l.recortar(r.cruzar(&sucio));
                match puntos {
                    Some(e) => {
                        for (i, &(c, frente, fondo)) in celdas.iter().enumerate() {
                            let x = r.x + i as i32 * 8 * e;
                            if fondo != 0 {
                                l.llenar(Rect::nuevo(x, r.y, 8 * e, r.alto), fondo);
                            }
                            l.caracter(x, r.y, c, e, frente);
                        }
                    }
                    None => celdas_con_letra(l, r, celdas, &mut texto_de.letra.borrow_mut()),
                }
                l.recortar(antes);
            }
            Pieza::Imagen(imagen) => pintar_imagen(l, r, imagen, sucio),
            Pieza::Terminal(celdas) => {
                let e = self.e;
                let antes = l.recortar(r.cruzar(&sucio));
                // Primero los fondos: un carácter ancho invade la celda siguiente.
                for (i, c) in celdas.iter().enumerate() {
                    if c.fondo != 0 {
                        l.llenar(Rect::nuevo(r.x + i as i32 * 8 * e, r.y, 8 * e, r.alto), c.fondo);
                    }
                }
                for (i, c) in celdas.iter().enumerate() {
                    pintar_celda(l, r.x + i as i32 * 8 * e, r.y, c, e);
                }
                l.recortar(antes);
            }
            Pieza::Caja(h) => aspecto::pintar(l, r, &h.0.caja, self.recursos),
            Pieza::Letrero { texto, estilo } => aspecto::pintar_texto(l, r, texto, &estilo.0.caja, self.recursos),
        }
    }
}

/// Como `renglon_de_texto`, con una letra de verdad.
fn renglon(l: &mut Lienzo<'_>, r: Rect, texto: &str, letra: &mut letras::Letra, color: u32) {
    let base = r.y + (r.alto - letra.alto()) / 2 + letra.subida();
    let antes = l.recorte();
    l.recortar(r.cruzar(&antes));
    if letra.medir(texto) <= r.ancho {
        letra.dibujar(l, r.x, base, texto, color);
    } else {
        let hueco = r.ancho - letra.medir("…");
        // El corte más largo que cabe con los puntos.
        let cortes: Vec<usize> = texto.char_indices().map(|c| c.0).collect();
        let (mut a, mut b) = (0, cortes.len());
        while a < b {
            let m = (a + b).div_ceil(2);
            if m < cortes.len() && letra.medir(&texto[..cortes[m]]) <= hueco {
                a = m;
            } else {
                b = m - 1;
            }
        }
        let fin = cortes.get(a).copied().unwrap_or(0);
        let x = letra.dibujar(l, r.x, base, &texto[..fin], color);
        letra.dibujar(l, x, base, "…", color);
    }
    l.recortar(antes);
}

/// Las celdas por tramos de un mismo color.
fn celdas_con_letra(l: &mut Lienzo<'_>, r: Rect, celdas: &[(char, u32, u32)], letra: &mut letras::Letra) {
    let ancho = letra.avance_celda().max(1);
    let mut tramo = String::new();
    let mut i = 0;
    while i < celdas.len() {
        let (_, frente, fondo) = celdas[i];
        tramo.clear();
        let desde = i;
        while i < celdas.len() && celdas[i].1 == frente && celdas[i].2 == fondo {
            tramo.push(celdas[i].0);
            i += 1;
        }
        let x = r.x + desde as i32 * ancho;
        if fondo != 0 {
            l.llenar(Rect::nuevo(x, r.y, (i - desde) as i32 * ancho, r.alto), fondo);
        }
        letra.dibujar_celdas(l, x, r.y, ancho, r.alto, &tramo, frente);
    }
}

/// La imagen en `r`, tomando el píxel más cercano.
fn pintar_imagen(l: &mut Lienzo<'_>, r: Rect, imagen: &Imagen, sucio: Rect) {
    let zona = r.cruzar(&sucio);
    let (w, h) = (i64::from(imagen.ancho), i64::from(imagen.alto));
    if r.ancho <= 0 || r.alto <= 0 || w == 0 {
        return;
    }
    // La columna de cada píxel avanza sumando, sin dividir.
    let ancho = i64::from(r.ancho);
    let (paso, resto) = (w / ancho, w % ancho);
    for y in zona.y..zona.abajo() {
        let fila = i64::from(y - r.y) * h / i64::from(r.alto);
        let desde = (fila * w) as usize;
        let Some(origen) = imagen.pixeles.get(desde..desde + w as usize) else { continue };
        let Some((x0, destino)) = l.renglon(y, zona.x, zona.ancho) else { continue };
        let primera = i64::from(x0 - r.x) * w;
        let (mut columna, mut sobra) = (primera / ancho, primera % ancho);
        for p in destino {
            *p = origen.get(columna as usize).map_or(0, |c| c | 0xff00_0000);
            (columna, sobra) = (columna + paso, sobra + resto);
            if sobra >= ancho {
                (columna, sobra) = (columna + 1, sobra - ancho);
            }
        }
    }
}
