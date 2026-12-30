//! El aspecto de toda caja que se ve en el escritorio y en los programas: se
//! lee de la configuración una vez y se pinta las veces que haga falta.
//! Declaración: `docs/declaraciones/aspecto.md`.

#![no_std]

extern crate alloc;

mod animar;
pub mod arbol;
mod curvas;
mod texto;
pub mod valores;

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use dibujo::borroso::{Cristal, Cristalero};
use dibujo::degradados::{Degradado, Tinta};
use dibujo::efectos::Imagen;
use dibujo::filtros::Filtro;
use dibujo::formas::{CIRCULO, Forma, Trazo};
use dibujo::sombras::{Geometria, SombraLista};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::{Ajustes, Objeto};
use letras::imagen::Imagenes;
use letras::{Coleccion, Lector, Letra, Pedido};

pub use animar::{Animador, entre};
pub use curvas::Curva;
pub use texto::{medir_texto, pintar_texto};
use valores::{Adorno, Alinear, Modo, PinturaEscrita, SombraEscrita};

/// Las claves de una caja, en el orden en que se leen.
pub const CLAVES: [&str; 47] = [
    "fondo",
    "color",
    "opacidad",
    "borde",
    "borde_color",
    "borde_estilo",
    "radio",
    "radio_potencia",
    "margen",
    "relleno",
    "sombra",
    "sombra_interior",
    "letra",
    "letra_tamano",
    "letra_peso",
    "letra_cursiva",
    "letra_espaciado",
    "letra_adorno",
    "texto_sombra",
    "alinear",
    "ajustar",
    "renglones",
    "ancho",
    "alto",
    "ancho_minimo",
    "ancho_maximo",
    "desenfoque",
    "desenfoque_ruido",
    "desenfoque_contraste",
    "desenfoque_brillo",
    "desenfoque_viveza",
    "desenfoque_oscurecido",
    "transicion",
    "transicion_curva",
    "animacion",
    "puntero",
    "desplazar",
    "escala",
    "giro",
    "marcas",
    "alto_minimo",
    "alto_maximo",
    "letra_ligaduras",
    "color_subrayado",
    "grosor_adorno",
    "separacion_renglones",
    "filtro",
];

/// Una sola clase de pintura.
#[derive(Clone, Debug)]
pub enum Fuente {
    Nada,
    Color(u32),
    Degradado(Rc<Degradado>),
    Imagen(Rc<str>, Modo),
}

impl Fuente {
    fn igual(&self, o: &Fuente) -> bool {
        match (self, o) {
            (Fuente::Nada, Fuente::Nada) => true,
            (Fuente::Color(a), Fuente::Color(b)) => a == b,
            (Fuente::Degradado(a), Fuente::Degradado(b)) => Rc::ptr_eq(a, b),
            (Fuente::Imagen(a, m), Fuente::Imagen(b, n)) => a == b && m == n,
            _ => false,
        }
    }
}

/// Con qué se pinta el fondo, el borde o el texto. Durante una transición,
/// `hacia` es a lo que va y cuánto (0 a 256).
#[derive(Clone, Debug)]
pub struct Pintura {
    pub de: Fuente,
    pub hacia: Option<(Fuente, u32)>,
}

impl Pintura {
    pub const fn nada() -> Pintura {
        Pintura { de: Fuente::Nada, hacia: None }
    }

    pub const fn color(c: u32) -> Pintura {
        Pintura { de: Fuente::Color(c), hacia: None }
    }

    fn dominante(&self) -> &Fuente {
        match &self.hacia {
            Some((a, t)) if *t >= 128 => a,
            _ => &self.de,
        }
    }

    fn igual(&self, o: &Pintura) -> bool {
        self.de.igual(&o.de)
            && match (&self.hacia, &o.hacia) {
                (Some((a, t)), Some((b, u))) => t == u && a.igual(b),
                (None, None) => true,
                _ => false,
            }
    }

    fn vacia(&self) -> bool {
        self.hacia.is_none() && matches!(self.de, Fuente::Nada | Fuente::Color(0..=0x00ff_ffff))
    }

    /// El color, si es uno solo y no está cambiando.
    fn lisa(&self) -> Option<u32> {
        match (&self.de, &self.hacia) {
            (Fuente::Color(c), None) => Some(*c),
            _ => None,
        }
    }
}

/// Una sombra de la caja (o del texto).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Capa {
    /// Sin radios ni exponente: los pone la caja al pintar.
    pub geometria: Geometria,
    pub color: u32,
    /// Cuánto se ve, de 0 a 256.
    pub peso: u32,
}

/// Hasta ocho capas, sin memoria aparte.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sombras {
    capas: [Capa; 8],
    n: usize,
}

impl Sombras {
    pub fn lista(&self) -> &[Capa] {
        &self.capas[..self.n]
    }

    pub fn agregar(&mut self, c: Capa) {
        if self.n < self.capas.len() {
            self.capas[self.n] = c;
            self.n += 1;
        }
    }
}

#[derive(Clone, Debug)]
pub struct Animacion {
    pub nombre: Rc<str>,
    pub ms: u32,
    pub curva: Rc<Curva>,
    /// 0 = sin fin.
    pub repeticiones: u32,
}

impl PartialEq for Animacion {
    fn eq(&self, o: &Animacion) -> bool {
        (&self.nombre, self.ms, self.repeticiones) == (&o.nombre, o.ms, o.repeticiones)
    }
}

/// Todo lo de una caja ya leído, en píxeles.
#[derive(Clone)]
pub struct Caja {
    pub fondo: Pintura,
    /// La del texto.
    pub color: Pintura,
    /// De 0 a 100.
    pub opacidad: u32,
    /// Arriba, derecha, abajo, izquierda (también `margen` y `relleno`).
    pub borde: [i32; 4],
    pub borde_color: Pintura,
    pub borde_estilo: Trazo,
    /// Arriba izquierda, arriba derecha, abajo derecha, abajo izquierda.
    pub radio: [i32; 4],
    /// Exponente de la esquina, en centésimas (200 = círculo).
    pub radio_potencia: u32,
    pub margen: [i32; 4],
    pub relleno: [i32; 4],
    pub sombra: Sombras,
    pub sombra_interior: Sombras,
    pub letra: Rc<Pedido>,
    letra_hecha: Option<Rc<RefCell<Letra>>>,
    pub letra_adorno: Adorno,
    /// El color de la línea de adorno; `None`, el del texto.
    pub color_subrayado: Option<u32>,
    pub grosor_adorno: i32,
    pub texto_sombra: Sombras,
    pub alinear: Alinear,
    /// Si el texto pasa al renglón siguiente por palabras.
    pub ajustar: bool,
    /// Cuántos renglones como mucho (0 = los que quepan).
    pub renglones: u32,
    pub separacion_renglones: i32,
    /// Si `<b>` y las demás marcas se entienden o se escriben tal cual.
    pub marcas: bool,
    pub ancho: Option<i32>,
    pub alto: Option<i32>,
    pub ancho_minimo: Option<i32>,
    pub ancho_maximo: Option<i32>,
    pub alto_minimo: Option<i32>,
    pub alto_maximo: Option<i32>,
    pub desenfoque: Option<Cristal>,
    /// En milisegundos.
    pub transicion: u32,
    pub transicion_curva: Rc<Curva>,
    pub animacion: Option<Animacion>,
    pub puntero: Option<Rc<str>>,
    /// Corrimiento de lo que se ve, sin mover su sitio.
    pub desplazar: (i32, i32),
    /// Tamaño de lo que se ve, en tanto por ciento, desde su centro.
    pub tamano_visto: i32,
    /// Giro de los degradados, en 65536 partes de vuelta.
    pub giro: i32,
    /// Los filtros de color de lo que se pinta, juntos en uno.
    pub filtro: Option<Filtro>,
    /// Cuándo termina cada cuadro de su imagen animada, en milisegundos. La pone
    /// `Animador` con la del fondo, si nadie la puso antes.
    pub pelicula: Option<Rc<[u32]>>,
    /// Cuánto lleva la película.
    pub momento: u32,
    /// Centésimas de píxel por unidad escrita.
    pub escala: i32,
    /// Resume lo escrito: dos cajas con la misma firma se ven igual.
    pub firma: u64,
}

fn firmar(mut f: u64, texto: &str) -> u64 {
    for b in texto.bytes().chain([0]) {
        f = (f ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    f
}

impl Caja {
    /// El color, si se ve como un rectángulo de uno solo y nada más.
    pub fn lisa(&self) -> Option<u32> {
        let sola = self.opacidad == 100
            && self.radio == [0; 4]
            && self.borde == [0; 4]
            && self.sombra.n == 0
            && self.sombra_interior.n == 0
            && self.desenfoque.is_none()
            && self.filtro.is_none()
            && self.desplazar == (0, 0)
            && self.tamano_visto == 100;
        self.fondo.lisa().filter(|_| sola)
    }

    /// La caja de fábrica: texto claro con la letra de puntos y nada más.
    pub fn vacia(escala: i32) -> Caja {
        let escala = escala.clamp(25, 800);
        Caja {
            fondo: Pintura::nada(),
            color: Pintura::color(0xffc0_caf5),
            opacidad: 100,
            borde: [0; 4],
            borde_color: Pintura::nada(),
            borde_estilo: Trazo::Solido,
            radio: [0; 4],
            radio_potencia: CIRCULO,
            margen: [0; 4],
            relleno: [0; 4],
            sombra: Sombras::default(),
            sombra_interior: Sombras::default(),
            letra: Rc::new(Pedido {
                familias: alloc::vec![String::from("puntos")],
                tamano: 16 * escala,
                peso: 400,
                cursiva: false,
                espaciado: 0,
                ligaduras: true,
                rasgos: Vec::new(),
            }),
            letra_hecha: None,
            letra_adorno: Adorno::Nada,
            color_subrayado: None,
            grosor_adorno: (escala / 100).max(1),
            texto_sombra: Sombras::default(),
            alinear: Alinear::Izquierda,
            ajustar: false,
            renglones: 0,
            separacion_renglones: 0,
            marcas: true,
            ancho: None,
            alto: None,
            ancho_minimo: None,
            ancho_maximo: None,
            alto_minimo: None,
            alto_maximo: None,
            desenfoque: None,
            transicion: 0,
            transicion_curva: Rc::new(Curva::lineal()),
            animacion: None,
            puntero: None,
            desplazar: (0, 0),
            tamano_visto: 100,
            giro: 0,
            filtro: None,
            pelicula: None,
            momento: 0,
            escala,
            firma: firmar(0xcbf2_9ce4_8422_2325, &escala.to_string()),
        }
    }

    /// La caja de un objeto de la configuración; `escala` en centésimas. Lo que
    /// no se entiende queda como de fábrica y se anota en `recursos`.
    pub fn de(o: &Objeto<'_>, escala: i32, recursos: &mut Recursos) -> Caja {
        let mut c = Caja::vacia(escala);
        for clave in CLAVES {
            if let Some(valor) = o.texto(clave)
                && let Err(e) = c.aplicar(clave, valor, recursos)
            {
                recursos.decir(format!("{clave}: {e}"));
            }
        }
        c.letra_hecha = Some(recursos.letra(&c.letra));
        c
    }

    /// Cambia una clave. Con `Err`, la caja queda como estaba.
    pub fn aplicar(&mut self, clave: &str, v: &str, recursos: &mut Recursos) -> Result<(), String> {
        let e = i64::from(self.escala);
        let px = |n: i32| (i64::from(n) * e / 100) as i32;
        let lados = |l: [i32; 4]| l.map(px);
        let largo = |v: &str| -> Result<Option<i32>, String> {
            if matches!(v.trim(), "auto" | "nada") { Ok(None) } else { Ok(Some(px(valores::numero(v, 0, 16384)?))) }
        };
        match clave {
            "fondo" => self.fondo = recursos.pintura(v)?,
            "color" => self.color = recursos.pintura(v)?,
            "opacidad" => self.opacidad = valores::numero(v, 0, 100)? as u32,
            "borde" => {
                // Un borde escrito se ve aunque no diga estilo.
                self.borde = lados(valores::medidas(v)?);
            }
            "borde_color" => self.borde_color = recursos.pintura(v)?,
            "borde_estilo" => self.borde_estilo = valores::trazo(v)?,
            "radio" => self.radio = lados(valores::radios(v)?),
            "radio_potencia" => self.radio_potencia = valores::centesimas(v)?.clamp(100, 1000) as u32,
            "margen" => self.margen = lados(valores::medidas(v)?),
            "relleno" => self.relleno = lados(valores::medidas(v)?),
            "sombra" | "sombra_interior" | "texto_sombra" => {
                let mut s = Sombras::default();
                for SombraEscrita { x, y, desenfoque, extension, color, potencia } in valores::sombras(v)? {
                    let geometria = Geometria {
                        radios: [0; 4],
                        exponente: CIRCULO,
                        x: px(x),
                        y: px(y),
                        desenfoque: px(desenfoque),
                        extension: px(extension),
                        potencia,
                        interior: clave == "sombra_interior",
                    };
                    s.agregar(Capa { geometria, color, peso: 256 });
                }
                match clave {
                    "sombra" => self.sombra = s,
                    "sombra_interior" => self.sombra_interior = s,
                    _ => self.texto_sombra = s,
                }
            }
            "letra" => {
                let familias: Vec<String> =
                    v.split(',').map(str::trim).filter(|f| !f.is_empty()).take(8).map(ToString::to_string).collect();
                if familias.is_empty() {
                    return Err(String::from("se esperaban nombres de letras separados por comas"));
                }
                self.pedir(|p| p.familias = familias);
            }
            "letra_tamano" => {
                let t = valores::centesimas(v)?.clamp(100, 50_000);
                self.pedir(|p| p.tamano = (t * e / 100) as i32);
            }
            "letra_peso" => {
                let n = valores::peso(v)?;
                self.pedir(|p| p.peso = n);
            }
            "letra_cursiva" => {
                let n = valores::si(v)?;
                self.pedir(|p| p.cursiva = n);
            }
            "letra_ligaduras" => {
                let n = valores::si(v)?;
                self.pedir(|p| p.ligaduras = n);
            }
            "letra_espaciado" => {
                let t = valores::centesimas(v)?.clamp(-2_000, 10_000);
                self.pedir(|p| p.espaciado = (t * e / 100) as i32);
            }
            "letra_adorno" => self.letra_adorno = valores::adorno(v)?,
            "color_subrayado" => self.color_subrayado = Some(valores::color(v)?),
            "grosor_adorno" => self.grosor_adorno = px(valores::numero(v, 1, 32)?).max(1),
            "alinear" => self.alinear = valores::alinear(v)?,
            "ajustar" => self.ajustar = valores::si(v)?,
            "renglones" => self.renglones = valores::numero(v, 0, 1000)? as u32,
            "separacion_renglones" => self.separacion_renglones = px(valores::numero(v, 0, 256)?),
            "marcas" => self.marcas = valores::si(v)?,
            "ancho" => self.ancho = largo(v)?,
            "alto" => self.alto = largo(v)?,
            "ancho_minimo" => self.ancho_minimo = largo(v)?,
            "ancho_maximo" => self.ancho_maximo = largo(v)?,
            "alto_minimo" => self.alto_minimo = largo(v)?,
            "alto_maximo" => self.alto_maximo = largo(v)?,
            "desenfoque" => {
                self.desenfoque = match v.trim() {
                    "nada" | "no" | "0" => None,
                    _ => {
                        let mut t = v.split_whitespace();
                        let tamano = px(valores::numero(t.next().unwrap_or(""), 1, 256)?);
                        let pasadas = match t.next() {
                            Some(n) => valores::numero(n, 1, 8)? as u32,
                            None => 3,
                        };
                        Some(Cristal { tamano, pasadas, ..Cristal::default() })
                    }
                };
            }
            "desenfoque_ruido" | "desenfoque_contraste" | "desenfoque_brillo" | "desenfoque_viveza"
            | "desenfoque_oscurecido" => {
                let n = valores::numero(v, 0, 1000)? as u32;
                if let Some(c) = &mut self.desenfoque {
                    match clave {
                        "desenfoque_ruido" => c.ruido = n,
                        "desenfoque_contraste" => c.contraste = n,
                        "desenfoque_brillo" => c.brillo = n,
                        "desenfoque_viveza" => c.viveza = n,
                        _ => c.oscurecer = n,
                    }
                }
            }
            "transicion" => self.transicion = valores::duracion(v)?,
            "transicion_curva" => self.transicion_curva = recursos.curva(v)?,
            "animacion" => {
                self.animacion = match valores::animacion(v)? {
                    None => None,
                    Some(a) => Some(Animacion {
                        nombre: Rc::from(a.nombre),
                        ms: a.ms,
                        curva: recursos.curva(a.curva)?,
                        repeticiones: a.repeticiones,
                    }),
                }
            }
            "puntero" => self.puntero = (v.trim() != "nada").then(|| Rc::from(v.trim())),
            "desplazar" => {
                let mut t = v.split_whitespace();
                let x = valores::numero(t.next().unwrap_or(""), -16384, 16384)?;
                let y = valores::numero(t.next().unwrap_or("0"), -16384, 16384)?;
                self.desplazar = (px(x), px(y));
            }
            "escala" => self.tamano_visto = valores::numero(v, 0, 1000)?,
            // Vueltas enteras incluidas: 360 gira una vez en una animación.
            "giro" => {
                let g = valores::centesimas(v)?.clamp(-3_600_000, 3_600_000);
                self.giro = (g * 65536 / 36_000) as i32;
            }
            "filtro" => self.filtro = valores::filtro(v)?,
            _ => return Err(String::from("clave que las cajas no tienen")),
        }
        self.firma = firmar(firmar(self.firma, clave), v);
        Ok(())
    }

    fn pedir(&mut self, cambio: impl FnOnce(&mut Pedido)) {
        cambio(Rc::make_mut(&mut self.letra));
    }

    /// Si las dos se pintan igual; mira solo lo que `entre` cambia, y con la firma
    /// lo demás.
    fn se_ve_como(&self, o: &Caja) -> bool {
        self.firma == o.firma
            && (self.opacidad, self.tamano_visto, self.giro) == (o.opacidad, o.tamano_visto, o.giro)
            && (self.borde, self.radio, self.margen, self.relleno) == (o.borde, o.radio, o.margen, o.relleno)
            && (self.ancho, self.alto, self.desplazar, self.filtro) == (o.ancho, o.alto, o.desplazar, o.filtro)
            && self.sombra.lista() == o.sombra.lista()
            && self.sombra_interior.lista() == o.sombra_interior.lista()
            && self.texto_sombra.lista() == o.texto_sombra.lista()
            && self.fondo.igual(&o.fondo)
            && self.color.igual(&o.color)
            && self.borde_color.igual(&o.borde_color)
    }

    /// Dónde se ve lo que ocupa `r`, con su corrimiento y su tamaño.
    pub fn vista(&self, r: Rect) -> Rect {
        let (dx, dy) = self.desplazar;
        if self.tamano_visto == 100 {
            return Rect::nuevo(r.x + dx, r.y + dy, r.ancho, r.alto);
        }
        let ancho = (i64::from(r.ancho) * i64::from(self.tamano_visto) / 100) as i32;
        let alto = (i64::from(r.alto) * i64::from(self.tamano_visto) / 100) as i32;
        Rect::nuevo(r.x + dx + (r.ancho - ancho) / 2, r.y + dy + (r.alto - alto) / 2, ancho, alto)
    }

    /// Todo lo que pintar en `r` puede tocar, sombras incluidas.
    pub fn alcance(&self, r: Rect) -> Rect {
        let r = self.vista(r);
        self.sombra.lista().iter().fold(r, |a, c| a.unir(&c.geometria.alcance(r)))
    }

    /// Con las sombras de su texto, que pueden salir de la caja.
    pub fn alcance_con_texto(&self, r: Rect) -> Rect {
        let vista = self.vista(r);
        self.texto_sombra.lista().iter().fold(self.alcance(r), |a, c| a.unir(&c.geometria.alcance(vista)))
    }

    /// Lo de dentro del borde y del relleno.
    pub fn dentro(&self, r: Rect) -> Rect {
        let lado = |i: usize| self.borde[i] + self.relleno[i];
        Rect::nuevo(r.x + lado(3), r.y + lado(0), r.ancho - lado(3) - lado(1), r.alto - lado(0) - lado(2))
    }

    /// El tamaño de la caja (sin margen) para un contenido de ese tamaño.
    pub fn medida(&self, ancho: i32, alto: i32) -> (i32, i32) {
        let lado = |i: usize| self.borde[i] + self.relleno[i];
        let acotar = |v: i32, fijo: Option<i32>, minimo: Option<i32>, maximo: Option<i32>| {
            fijo.unwrap_or_else(|| v.min(maximo.unwrap_or(i32::MAX)).max(minimo.unwrap_or(0)))
        };
        (
            acotar(ancho + lado(3) + lado(1), self.ancho, self.ancho_minimo, self.ancho_maximo),
            acotar(alto + lado(0) + lado(2), self.alto, self.alto_minimo, self.alto_maximo),
        )
    }
}

/// Cuántos bytes de imágenes se guardan, de las abiertas y de las escaladas.
const IMAGENES: usize = 96 << 20;
const SOMBRAS: usize = 96;

struct Escalada {
    ruta: Rc<str>,
    cuadro: usize,
    filtro: Option<Filtro>,
    ancho: i32,
    alto: i32,
    pixeles: Rc<Vec<u32>>,
}

struct Cuadros {
    nombre: String,
    /// (porcentaje, `clave: valor; …`), en orden.
    lista: Vec<(u32, String)>,
}

/// Los recursos de un programa de la sesión, con sus propias conexiones a los
/// archivos. Falta `cargar`.
pub fn abrir_recursos(s: &entorno::Sesion) -> Result<Recursos, biblioteca::Error> {
    let otro = |c: &biblioteca::Canal| c.manija().duplicar_igual().map(biblioteca::Canal::desde_manija);
    // Sin carpeta propia no hay letras ni imágenes de la persona.
    let usuarios = usuarios::Cliente::nuevo(otro(&s.usuarios)?);
    let casa = usuarios.yo().and_then(|y| usuarios.info_usuario(&y.nombre)).map(|i| i.inicio).unwrap_or_default();
    let suya = casa.clone();
    let lector = || -> Result<Box<dyn Lector>, biblioteca::Error> {
        Ok(Box::new(letras::LectorArchivos { cliente: archivos_cliente::Cliente::nuevo(otro(&s.archivos)?), casa: casa.clone() }))
    };
    let mut r = Recursos::nuevo(Coleccion::nueva(lector()?), lector()?);
    r.casa = suya;
    Ok(r)
}

/// Letras, imágenes, curvas y fotogramas ya cargados, y la memoria de trabajo.
pub struct Recursos {
    coleccion: Coleccion,
    lector: Box<dyn Lector>,
    curvas: Vec<(String, Rc<Curva>)>,
    fotogramas: Vec<Cuadros>,
    /// `None`: no se pudo abrir, y no se vuelve a probar.
    abiertas: Vec<(Rc<str>, Option<Rc<Imagenes>>)>,
    escaladas: Vec<Escalada>,
    sombras: Vec<((Geometria, i32, i32), Rc<SombraLista>)>,
    cristalero: Cristalero,
    texto: texto::Taller,
    /// Las cajas ya resueltas: firma de lo que se pidió y la caja, si pide algo distinto.
    cajas: Vec<(arbol::Pedida, Option<Caja>)>,
    problemas: Vec<String>,
    casa: String,
    /// El filtro de la caja que se está pintando y cuánto lleva su película.
    filtro: Option<Filtro>,
    momento: u32,
}

impl Recursos {
    pub fn nuevo(coleccion: Coleccion, lector: Box<dyn Lector>) -> Recursos {
        Recursos {
            coleccion,
            lector,
            curvas: Vec::new(),
            fotogramas: Vec::new(),
            abiertas: Vec::new(),
            escaladas: Vec::new(),
            sombras: Vec::new(),
            cristalero: Cristalero::default(),
            texto: texto::Taller::default(),
            cajas: Vec::new(),
            problemas: Vec::new(),
            casa: String::new(),
            filtro: None,
            momento: 0,
        }
    }

    /// Lee `[curva.NOMBRE]` y `[fotogramas.NOMBRE]` y olvida lo guardado de la
    /// configuración anterior. Va antes de `Caja::de`.
    pub fn cargar(&mut self, a: &Ajustes) {
        self.curvas.clear();
        self.fotogramas.clear();
        self.abiertas.clear();
        self.escaladas.clear();
        self.sombras.clear();
        self.texto.olvidar();
        self.cajas.clear();
        for nombre in a.objetos("curva") {
            let o = a.objeto("curva", nombre, "");
            let leida = if let Some(v) = o.texto("puntos").filter(|v| !v.is_empty()) {
                let mut p = [0; 4];
                let mut n = 0;
                for t in v.split(',') {
                    match valores::centesimas(t) {
                        Ok(x) if n < 4 => p[n] = (x.clamp(-1000, 1000) * 65536 / 100) as i32,
                        _ => n = 4,
                    }
                    n += 1;
                }
                (n == 4).then(|| Curva::bezier(p))
            } else {
                o.texto("resorte").and_then(|v| {
                    let mut t = v.split(',');
                    let (k, c) = (valores::numero(t.next()?, 1, 2000).ok()?, valores::numero(t.next()?, 0, 500).ok()?);
                    // Con más masa, el resorte y el freno cuentan menos.
                    let masa = match t.next() {
                        Some(m) => valores::centesimas(m).ok()?.clamp(10, 10_000) as i32,
                        None => 100,
                    };
                    Some(Curva::resorte(k * 100 / masa, c * 100 / masa))
                })
            };
            match leida {
                Some(c) => self.curvas.push((String::from(nombre), Rc::new(c))),
                None => self.decir(format!("curva.{nombre}: se esperaba puntos = x1, y1, x2, y2 o resorte = RIGIDEZ, FRENO")),
            }
        }
        for nombre in a.objetos("fotogramas") {
            let o = a.objeto("fotogramas", nombre, "");
            let lista: Vec<(u32, String)> = (0..=100u32)
                .filter_map(|p| o.texto(&p.to_string()).map(|v| (p, String::from(v))))
                .collect();
            self.fotogramas.push(Cuadros { nombre: String::from(nombre), lista });
        }
    }

    /// La carpeta de la persona, lo que vale `~`.
    pub fn casa(&self) -> &str {
        &self.casa
    }

    /// Lo que sigue se pinta para esa caja.
    fn atender(&mut self, c: &Caja) {
        (self.filtro, self.momento) = (c.filtro, c.momento);
    }

    /// Cuándo termina cada cuadro de una imagen animada, en milisegundos; `None`
    /// si es de un solo cuadro.
    pub fn pelicula(&mut self, ruta: &Rc<str>) -> Option<Rc<[u32]>> {
        let i = self.abrir(ruta)?;
        if i.cuadros.len() < 2 {
            return None;
        }
        let mut fin = 0u32;
        let fines = i.cuadros.iter().map(|c| {
            fin = fin.saturating_add(c.ms.clamp(10, 60_000));
            fin
        });
        Some(fines.collect())
    }

    /// La del fondo de una caja.
    fn pelicula_de(&mut self, c: &Caja) -> Option<Rc<[u32]>> {
        match &c.fondo.de {
            Fuente::Imagen(ruta, _) => self.pelicula(&ruta.clone()),
            _ => None,
        }
    }

    /// Los valores que no se entendieron desde la última vez.
    pub fn problemas(&mut self) -> Vec<String> {
        core::mem::take(&mut self.problemas)
    }

    fn decir(&mut self, texto: String) {
        if self.problemas.len() < 64 && !self.problemas.contains(&texto) {
            self.problemas.push(texto);
        }
    }

    pub fn curva(&mut self, nombre: &str) -> Result<Rc<Curva>, String> {
        let nombre = nombre.trim();
        if let Some((_, c)) = self.curvas.iter().find(|(n, _)| n == nombre) {
            return Ok(c.clone());
        }
        let c = Rc::new(Curva::de_fabrica(nombre).ok_or_else(|| {
            format!("se esperaba lineal, suave, entrar, salir, entrar_y_salir, resorte o una [curva.…], no «{nombre}»")
        })?);
        self.curvas.push((String::from(nombre), c.clone()));
        Ok(c)
    }

    fn pintura(&mut self, v: &str) -> Result<Pintura, String> {
        let de = match valores::pintura(v)? {
            PinturaEscrita::Nada => Fuente::Nada,
            PinturaEscrita::Color(c) => Fuente::Color(c),
            PinturaEscrita::Degradado(tipo, paradas) => Fuente::Degradado(Rc::new(Degradado::nuevo(tipo, &paradas))),
            PinturaEscrita::Imagen(ruta, modo) => Fuente::Imagen(Rc::from(ruta.as_str()), modo),
        };
        Ok(Pintura { de, hacia: None })
    }

    /// Las cajas de cada fotograma de `nombre` sobre `base`, con la primera y
    /// la última siempre puestas.
    fn cuadros(&mut self, nombre: &str, base: &Caja) -> Vec<(u32, Caja)> {
        let Some(lista) = self.fotogramas.iter().find(|f| f.nombre == nombre).map(|f| f.lista.clone()) else {
            self.decir(format!("animacion: no hay [fotogramas.{nombre}]"));
            return Vec::new();
        };
        let mut cuadros = Vec::with_capacity(lista.len() + 2);
        if lista.first().is_none_or(|c| c.0 != 0) {
            cuadros.push((0, base.clone()));
        }
        for (punto, texto) in lista {
            let mut c = base.clone();
            // Un trozo sin `:` sigue siendo del valor anterior (varias sombras).
            let mut resto = texto.as_str();
            while !resto.is_empty() {
                let mut fin = resto.find(';').unwrap_or(resto.len());
                while fin < resto.len() {
                    let tras = &resto[fin + 1..];
                    let sigue = tras.split(';').next().unwrap_or("");
                    if sigue.contains(':') || sigue.trim().is_empty() {
                        break;
                    }
                    fin += 1 + sigue.len();
                }
                if let Some((clave, valor)) = resto[..fin].split_once(':')
                    && let Err(e) = c.aplicar(clave.trim(), valor.trim(), self)
                {
                    self.decir(format!("fotogramas.{nombre}: {}: {e}", clave.trim()));
                }
                resto = resto.get(fin + 1..).unwrap_or("");
            }
            c.letra_hecha = Some(self.letra(&c.letra));
            cuadros.push((punto, c));
        }
        if cuadros.last().is_none_or(|c| c.0 != 100) {
            cuadros.push((100, base.clone()));
        }
        cuadros
    }

    /// La letra de un pedido; la colección la abre una sola vez.
    pub fn letra(&mut self, p: &Pedido) -> Rc<RefCell<Letra>> {
        self.coleccion.elegir(p)
    }

    /// Vuelve a mirar las carpetas de letras; `true` si hay nuevas y por tanto
    /// hay que repintar.
    pub fn revisar_letras(&mut self) -> bool {
        let hay = self.coleccion.revisar();
        if hay {
            self.texto.olvidar();
            self.cajas.clear();
        }
        hay
    }

    fn abrir(&mut self, ruta: &Rc<str>) -> Option<Rc<Imagenes>> {
        if let Some((_, i)) = self.abiertas.iter().find(|(r, _)| r == ruta) {
            return i.clone();
        }
        let leida = match self.lector.leer(ruta) {
            None => Err(String::from("no se pudo leer")),
            Some(datos) => letras::imagen::abrir(&datos),
        };
        let imagen = match leida {
            Ok(i) => Some(Rc::new(i)),
            Err(e) => {
                self.decir(format!("imagen {ruta}: {e}"));
                None
            }
        };
        let pesa = |i: &Option<Rc<Imagenes>>| {
            i.as_ref().map_or(0, |i| i.cuadros.iter().map(|c| c.pixeles.len() * 4).sum::<usize>())
        };
        let mut total: usize = pesa(&imagen) + self.abiertas.iter().map(|(_, i)| pesa(i)).sum::<usize>();
        while (total > IMAGENES || self.abiertas.len() >= 64) && !self.abiertas.is_empty() {
            total -= pesa(&self.abiertas.remove(0).1);
        }
        self.abiertas.push((ruta.clone(), imagen.clone()));
        imagen
    }

    /// La imagen a `ancho`×`alto`, escalada una vez.
    fn escalada(&mut self, ruta: &Rc<str>, ancho: i32, alto: i32) -> Option<Rc<Vec<u32>>> {
        let original = self.abrir(ruta)?;
        let filtro = self.filtro;
        let mut fin = 0u32;
        let n = original.cuadros.iter().position(|c| {
            fin = fin.saturating_add(c.ms.clamp(10, 60_000));
            self.momento < fin
        });
        let n = n.unwrap_or(0);
        let igual = |e: &&Escalada| (e.ancho, e.alto, e.cuadro, e.filtro) == (ancho, alto, n, filtro) && &e.ruta == ruta;
        if let Some(e) = self.escaladas.iter().find(igual) {
            return Some(e.pixeles.clone());
        }
        let cuadro = original.cuadros.get(n)?;
        let mut pixeles = letras::imagen::escalar(&cuadro.pixeles, original.ancho, original.alto, ancho as u32, alto as u32);
        if let Some(f) = filtro {
            pixeles.iter_mut().for_each(|p| *p = f.color(*p));
        }
        let pixeles = Rc::new(pixeles);
        let mut total: usize = pixeles.len() * 4 + self.escaladas.iter().map(|e| e.pixeles.len() * 4).sum::<usize>();
        while (total > IMAGENES || self.escaladas.len() >= 256) && !self.escaladas.is_empty() {
            total -= self.escaladas.remove(0).pixeles.len() * 4;
        }
        self.escaladas.push(Escalada { ruta: ruta.clone(), cuadro: n, filtro, ancho, alto, pixeles: pixeles.clone() });
        Some(pixeles)
    }

    /// Lo que hace falta para pintar una imagen en `r`: píxeles, medidas,
    /// esquina y si se repite.
    fn imagen(&mut self, ruta: &Rc<str>, modo: Modo, r: Rect, escala: i32) -> Option<(Rc<Vec<u32>>, i32, i32, i32, i32)> {
        let original = self.abrir(ruta)?;
        let (w, h) = (i64::from(original.ancho.max(1)), i64::from(original.alto.max(1)));
        let (a, b) = (i64::from(r.ancho), i64::from(r.alto));
        let (ancho, alto) = match modo {
            Modo::Estirar => (a, b),
            Modo::Cubrir if a * h >= b * w => (a, (h * a + w - 1) / w),
            Modo::Cubrir => ((w * b + h - 1) / h, b),
            Modo::Contener if a * h <= b * w => (a, h * a / w),
            Modo::Contener => (w * b / h, b),
            Modo::Repetir | Modo::Centrar => (w * i64::from(escala) / 100, h * i64::from(escala) / 100),
        };
        let (ancho, alto) = (ancho.clamp(1, 8192) as i32, alto.clamp(1, 8192) as i32);
        if i64::from(ancho) * i64::from(alto) > 1 << 24 {
            return None;
        }
        let pixeles = self.escalada(ruta, ancho, alto)?;
        let (x, y) = if modo == Modo::Repetir {
            (r.x, r.y)
        } else {
            (r.x + (r.ancho - ancho) / 2, r.y + (r.alto - alto) / 2)
        };
        Some((pixeles, ancho, alto, x, y))
    }

    /// Llama a `usar` con la tinta de `p` repartida en `r`.
    fn con_tinta(&mut self, p: &Pintura, r: Rect, giro: i32, escala: i32, usar: impl FnOnce(&Tinta<'_>)) {
        let mut una = |f: &Fuente| match f {
            Fuente::Imagen(ruta, modo) => (self.imagen(ruta, *modo, r, escala), *modo == Modo::Repetir),
            _ => (None, false),
        };
        let de = una(&p.de);
        let a = p.hacia.as_ref().map(|(f, _)| una(f));
        fn tinta<'a>(
            f: &'a Fuente,
            imagen: &'a (Option<(Rc<Vec<u32>>, i32, i32, i32, i32)>, bool),
            r: Rect,
            giro: i32,
            filtro: Option<Filtro>,
        ) -> Tinta<'a> {
            match f {
                Fuente::Nada => Tinta::Color(0),
                Fuente::Color(c) => Tinta::Color(filtro.map_or(*c, |f| f.color(*c))),
                Fuente::Degradado(d) => Tinta::Degradado { degradado: d, caja: r, giro },
                Fuente::Imagen(..) => match &imagen.0 {
                    Some((pixeles, ancho, alto, x, y)) => {
                        match Imagen::nueva(pixeles, *ancho as u32, *alto as u32, *ancho as usize) {
                            Some(i) => Tinta::Imagen { imagen: i, x: *x, y: *y, repetir: imagen.1 },
                            None => Tinta::Color(0),
                        }
                    }
                    None => Tinta::Color(0),
                },
            }
        }
        // Las imágenes ya vienen filtradas; los degradados se filtran al pintar.
        let filtro = self.filtro;
        let primera = tinta(&p.de, &de, r, giro, filtro);
        let del_degradado = |f: &Fuente| filtro.filter(|_| matches!(f, Fuente::Degradado(_)));
        let filtrada = del_degradado(&p.de).map(|filtro| Tinta::Filtrada { de: &primera, filtro });
        let primera = filtrada.as_ref().unwrap_or(&primera);
        match (&p.hacia, &a) {
            (Some((f, t)), Some(imagen)) => {
                let segunda = tinta(f, imagen, r, giro, filtro);
                let filtrada = del_degradado(f).map(|filtro| Tinta::Filtrada { de: &segunda, filtro });
                usar(&Tinta::Mezcla { de: primera, a: filtrada.as_ref().unwrap_or(&segunda), t: *t });
            }
            _ => usar(primera),
        }
    }

    fn sombra(&mut self, g: Geometria, r: Rect) -> Rc<SombraLista> {
        let (ancho, alto) = g.reducida(r.ancho, r.alto);
        let clave = (g, ancho, alto);
        // La recién usada queda al final: las de una transición no echan a las fijas.
        if let Some(k) = self.sombras.iter().rposition(|(c, _)| *c == clave) {
            let guardada = self.sombras.remove(k);
            let s = guardada.1.clone();
            self.sombras.push(guardada);
            return s;
        }
        let s = Rc::new(SombraLista::nueva(g, r.ancho, r.alto));
        if self.sombras.len() >= SOMBRAS {
            self.sombras.remove(0);
        }
        self.sombras.push((clave, s.clone()));
        s
    }
}

/// `color` con su alfa por `parte` (0 a 255).
fn atenuar(color: u32, parte: u32) -> u32 {
    color & 0x00ff_ffff | ((color >> 24) * parte.min(255) / 255) << 24
}

fn pintar_sombras(l: &mut Lienzo<'_>, r: Rect, c: &Caja, s: &Sombras, parte: u32, recursos: &mut Recursos) {
    // La primera escrita queda encima.
    for capa in s.lista().iter().rev() {
        let geometria = Geometria { radios: c.radio, exponente: c.radio_potencia, ..capa.geometria };
        let color = c.filtro.map_or(capa.color, |f| f.color(capa.color));
        let color = atenuar(color, parte * capa.peso / 256);
        if color >> 24 != 0 && !r.vacio() && !geometria.alcance(r).cruzar(&l.recorte()).vacio() {
            recursos.sombra(geometria, r).pintar(l, r, color);
        }
    }
}

/// Sombra, lo desenfocado de detrás, fondo, sombra interior y borde de `c` en
/// `r` (la caja ya sin su margen).
pub fn pintar(l: &mut Lienzo<'_>, r: Rect, c: &Caja, recursos: &mut Recursos) {
    recursos.atender(c);
    // Un color liso, sin nada más, cuesta lo que llenar el rectángulo.
    if let Some(color) = c.lisa() {
        if color >> 24 != 0 {
            l.llenar(r, color);
        }
        return;
    }
    let r = c.vista(r);
    let parte = c.opacidad.min(100) * 255 / 100;
    if r.vacio() || parte == 0 {
        return;
    }
    pintar_sombras(l, r, c, &c.sombra, parte, recursos);
    if r.cruzar(&l.recorte()).vacio() {
        return;
    }
    let forma = Forma::nueva(r, c.radio, c.radio_potencia);
    if let Some(cristal) = &c.desenfoque {
        let zona = r.cruzar(&l.todo());
        if let Some(listo) = recursos.cristalero.aplicar(l.pixeles, l.paso, zona, cristal)
            && let Some(imagen) = Imagen::nueva(listo, zona.ancho as u32, zona.alto as u32, zona.ancho as usize)
        {
            forma.llenar(l, &Tinta::Imagen { imagen, x: zona.x, y: zona.y, repetir: false }, parte);
        }
    }
    if !c.fondo.vacia() {
        recursos.con_tinta(&c.fondo, r, c.giro, c.escala, |t| forma.llenar(l, t, parte));
    }
    pintar_sombras(l, r, c, &c.sombra_interior, parte, recursos);
    if c.borde != [0; 4] && !c.borde_color.vacia() {
        recursos.con_tinta(&c.borde_color, r, c.giro, c.escala, |t| {
            forma.marco(l, c.borde, c.borde_estilo, t, parte)
        });
    }
}
