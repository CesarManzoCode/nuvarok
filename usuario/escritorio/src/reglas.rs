//! Las reglas de ventana (`[regla.NOMBRE]`), de espacio (`[espacio.NOMBRE]`) y
//! de pantalla (`[monitor.NOMBRE]`): a quién se aplican y qué cambian. Van en el
//! orden en que están escritas y la última gana.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aspecto::{Caja, Pintura, Recursos};
use dibujo::Rect;
use entorno::ajustes::{Ajustes, Objeto};

use crate::acomodos::{Clase, Opciones, milesimas};
use crate::animaciones::Estilo;

// --- Textos con comodines ----------------------------------------------------------------

/// Un texto con comodines: `*` es lo que sea, `?` un carácter y `|` separa
/// opciones; con `!` delante vale lo que no coincide. No distingue mayúsculas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patron {
    al_reves: bool,
    opciones: Vec<Vec<char>>,
}

fn igual(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

impl Patron {
    pub fn de(texto: &str) -> Patron {
        let t = texto.trim();
        let (al_reves, t) = t.strip_prefix('!').map_or((false, t), |r| (true, r));
        Patron { al_reves, opciones: t.split('|').map(|o| o.trim().chars().take(256).collect()).collect() }
    }

    pub fn casa(&self, texto: &str) -> bool {
        self.opciones.iter().any(|o| Self::una(o, texto)) != self.al_reves
    }

    fn una(p: &[char], texto: &str) -> bool {
        let (mut i, mut resto) = (0, texto);
        // Dónde volver si lo de después del último `*` no coincide.
        let mut vuelta: Option<(usize, &str)> = None;
        loop {
            let mut letras = resto.chars();
            match (p.get(i), letras.next()) {
                (Some('*'), _) => {
                    vuelta = Some((i, resto));
                    i += 1;
                }
                (None, None) => return true,
                (Some(q), Some(c)) if *q == '?' || igual(*q, c) => {
                    i += 1;
                    resto = letras.as_str();
                }
                _ => {
                    let Some((estrella, desde)) = vuelta else { return false };
                    let mut l = desde.chars();
                    if l.next().is_none() {
                        return false;
                    }
                    vuelta = Some((estrella, l.as_str()));
                    (i, resto) = (estrella + 1, l.as_str());
                }
            }
        }
    }
}

// --- Medidas ------------------------------------------------------------------------------

/// Un punto o una medida de una regla: en puntos o en parte de la pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medida {
    Puntos(i32),
    /// Desde la orilla de enfrente.
    DesdeElFin(i32),
    /// Milésimas.
    Parte(i32),
}

impl Medida {
    pub fn de(t: &str) -> Option<Medida> {
        if let Some(p) = t.strip_suffix('%') {
            return Some(Medida::Parte((milesimas(p)? / 100).clamp(-10_000, 10_000) as i32));
        }
        if let Some(p) = t.strip_prefix('-') {
            return p.parse::<i32>().ok().map(|n| Medida::DesdeElFin(n.min(32_767)));
        }
        t.parse::<i32>().ok().map(|n| Medida::Puntos(n.clamp(-32_767, 32_767)))
    }

    pub fn dos(t: &str) -> Option<(Medida, Medida)> {
        let mut p = t.split_whitespace();
        let r = (Medida::de(p.next()?)?, Medida::de(p.next()?)?);
        p.next().is_none().then_some(r)
    }

    /// Cuánto es de `total`; `propio` es lo que mide lo que se coloca.
    pub fn en(self, total: i32, propio: i32) -> i32 {
        match self {
            Medida::Puntos(n) => n,
            Medida::DesdeElFin(n) => total - propio - n,
            Medida::Parte(m) => (i64::from(total) * i64::from(m) / 1000) as i32,
        }
    }
}

/// `8`, `8 12` u `8 12 8 12`: arriba, derecha, abajo, izquierda.
pub fn lados(t: &str) -> Option<[i32; 4]> {
    let mut v = [0; 4];
    let mut n = 0;
    for p in t.split_whitespace() {
        *v.get_mut(n)? = p.parse::<i32>().ok()?.clamp(-1000, 1000);
        n += 1;
    }
    Some(match n {
        1 => [v[0]; 4],
        2 => [v[0], v[1], v[0], v[1]],
        3 => [v[0], v[1], v[2], v[1]],
        4 => v,
        _ => return None,
    })
}

// --- Lo que una regla cambia --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Contiene {
    #[default]
    Nada,
    Foto,
    Video,
    Juego,
}

impl Contiene {
    pub fn de(t: &str) -> Option<Contiene> {
        Some(match t {
            "nada" => Contiene::Nada,
            "foto" => Contiene::Foto,
            "video" => Contiene::Video,
            "juego" => Contiene::Juego,
            _ => return None,
        })
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Contiene::Nada => "nada",
            Contiene::Foto => "foto",
            Contiene::Video => "video",
            Contiene::Juego => "juego",
        }
    }
}

/// Mientras está, no se apaga la pantalla ni se bloquea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Despierta {
    No,
    Siempre,
    ConFoco,
    Completa,
}

/// Bits de `AspectoDeVentana::ignorar`.
pub mod ignorar {
    pub const COMPLETA: u8 = 1;
    pub const MAXIMIZAR: u8 = 2;
    pub const ENFOCAR: u8 = 4;
    pub const MINIMIZAR: u8 = 8;
}

/// Lo propio de una ventana. Lo que no está puesto es lo general.
#[derive(Clone, Debug, Default)]
pub struct AspectoDeVentana {
    /// De 0 a 255. `opacidad` multiplica a la que toque; las otras la reemplazan.
    pub opacidad: Option<u32>,
    pub opacidad_activa: Option<u32>,
    pub opacidad_inactiva: Option<u32>,
    pub opacidad_completa: Option<u32>,
    /// Los adornos se ven opacos aunque el contenido no.
    pub opaca: Option<bool>,
    /// La transparencia que trae el contenido; con `false` se pinta opaco.
    pub transparencia: Option<bool>,
    /// Grosor del borde.
    pub borde: Option<i32>,
    pub borde_activo: Option<Pintura>,
    pub borde_inactivo: Option<Pintura>,
    pub radio: Option<i32>,
    /// Centésimas (200 = círculo).
    pub radio_potencia: Option<i32>,
    pub sombra: Option<bool>,
    pub resplandor: Option<bool>,
    pub desenfoque: Option<bool>,
    /// El desenfoque es del fondo de pantalla, sin lo que haya en medio.
    pub del_fondo: Option<bool>,
    /// Se oscurece cuando no tiene el foco.
    pub oscurecer: Option<bool>,
    /// Oscurece todo lo que la rodea.
    pub oscurecer_alrededor: Option<bool>,
    /// Al agrandarla se ven los puntos, sin suavizar.
    pub sin_suavizar: Option<bool>,
    pub animar: Option<bool>,
    pub animacion: Option<Estilo>,
    /// Si lleva borde, sombra, título y esquinas.
    pub adornos: Option<bool>,
    /// Si lleva barra de título.
    pub titulo: Option<bool>,
    /// Se muestra al capturar o compartir la pantalla.
    pub compartir: Option<bool>,
    /// Se presenta sin esperar a la pantalla, y con refresco variable.
    pub inmediata: Option<bool>,
    pub variable: Option<bool>,
    pub hdr: Option<bool>,
    /// Sigue dibujándose aunque no se vea.
    pub dibujar_oculta: Option<bool>,

    pub confinar_puntero: Option<bool>,
    pub enfocar_al_pedir: Option<bool>,
    pub despierta: Option<Despierta>,
    pub mantener_proporcion: Option<bool>,
    pub tamano_minimo: Option<(Medida, Medida)>,
    pub tamano_maximo: Option<(Medida, Medida)>,
    pub sin_tamano_maximo: Option<bool>,
    pub sin_foco: Option<bool>,
    pub sin_foco_del_raton: Option<bool>,
    pub mantener_foco: Option<bool>,
    /// `true`: los atajos del escritorio no actúan con ella; `false`: no puede pedirlo.
    pub atajos_suyos: Option<bool>,
    pub arrastrar: Option<bool>,
    pub recordar_tamano: Option<bool>,
    /// Milésimas por las que se multiplica la rueda, y el desplazamiento del panel táctil.
    pub rueda: Option<i32>,
    pub desplazamiento: Option<i32>,
    pub completa_como_pida: Option<bool>,
    pub ignorar: Option<u8>,
    pub grupo_prohibido: Option<bool>,
}

fn si(v: &str) -> Result<Option<bool>, String> {
    match v {
        "si" => Ok(Some(true)),
        "no" => Ok(Some(false)),
        _ => Err(format!("«{}» no es `si` ni `no`", v)),
    }
}

fn entero(v: &str, menor: i32, mayor: i32) -> Result<Option<i32>, String> {
    match v.trim_end_matches('%').parse::<i32>() {
        Ok(n) if (menor..=mayor).contains(&n) => Ok(Some(n)),
        _ => Err(format!("«{}» no es un número de {} a {}", v, menor, mayor)),
    }
}

fn opacidad(v: &str) -> Result<Option<u32>, String> {
    Ok(entero(v, 0, 100)?.map(|n| (n * 255 / 100) as u32))
}

fn por_mil(v: &str) -> Result<Option<i32>, String> {
    milesimas(v).filter(|n| (0..=100_000).contains(n)).map(|n| Some(n as i32)).ok_or_else(|| format!("«{}» no es un número", v))
}

fn dos(v: &str) -> Result<Option<(Medida, Medida)>, String> {
    Medida::dos(v).map(Some).ok_or_else(|| format!("«{}» no son dos medidas: `640 480` o `50% 60%`", v))
}

fn pintura(v: &str, recursos: &mut Recursos) -> Result<Option<Pintura>, String> {
    let mut c = Caja::vacia(100);
    c.aplicar("borde_color", v, recursos)?;
    Ok(Some(c.borde_color))
}

impl AspectoDeVentana {
    /// Pone lo que dice una clave; `false` si no es de las de aquí. `nada` la quita.
    pub fn poner(&mut self, clave: &str, v: &str, recursos: &mut Recursos) -> Result<bool, String> {
        let quitar = v == "nada" || v.is_empty();
        macro_rules! campo {
            ($c:ident, $e:expr) => {{
                self.$c = if quitar { None } else { $e? };
            }};
        }
        match clave {
            "opacidad" => campo!(opacidad, opacidad(v)),
            "opacidad_activa" => campo!(opacidad_activa, opacidad(v)),
            "opacidad_inactiva" => campo!(opacidad_inactiva, opacidad(v)),
            "opacidad_completa" => campo!(opacidad_completa, opacidad(v)),
            "opaca" => campo!(opaca, si(v)),
            "transparencia" => campo!(transparencia, si(v)),
            "borde" => campo!(borde, entero(v, 0, 100)),
            "borde_activo" => campo!(borde_activo, pintura(v, recursos)),
            "borde_inactivo" => campo!(borde_inactivo, pintura(v, recursos)),
            "radio" => campo!(radio, entero(v, 0, 1000)),
            "radio_potencia" => campo!(radio_potencia, por_mil(v).map(|n| n.map(|n| (n / 10).clamp(100, 1000)))),
            "sombra" => campo!(sombra, si(v)),
            "resplandor" => campo!(resplandor, si(v)),
            "desenfoque" => campo!(desenfoque, si(v)),
            "desenfoque_del_fondo" => campo!(del_fondo, si(v)),
            "oscurecer" => campo!(oscurecer, si(v)),
            "oscurecer_alrededor" => campo!(oscurecer_alrededor, si(v)),
            "sin_suavizar" => campo!(sin_suavizar, si(v)),
            "animar" => campo!(animar, si(v)),
            "animacion" => campo!(animacion, Estilo::de(v).map(Some).ok_or_else(|| format!("«{}» no es un estilo de animación", v))),
            "adornos" => campo!(adornos, si(v)),
            "barra_de_titulo" => campo!(titulo, si(v)),
            "compartir" => campo!(compartir, si(v)),
            "inmediata" => campo!(inmediata, si(v)),
            "refresco_variable" => campo!(variable, si(v)),
            "hdr" => campo!(hdr, si(v)),
            "dibujar_oculta" => campo!(dibujar_oculta, si(v)),
            "confinar_puntero" => campo!(confinar_puntero, si(v)),
            "enfocar_al_pedir" => campo!(enfocar_al_pedir, si(v)),
            "impedir_inactividad" => campo!(despierta, match v {
                "no" => Ok(Some(Despierta::No)),
                "siempre" => Ok(Some(Despierta::Siempre)),
                "con_foco" => Ok(Some(Despierta::ConFoco)),
                "completa" => Ok(Some(Despierta::Completa)),
                _ => Err(format!("«{}» no vale: no, siempre, con_foco o completa", v)),
            }),
            "mantener_proporcion" => campo!(mantener_proporcion, si(v)),
            "tamano_minimo" => campo!(tamano_minimo, dos(v)),
            "tamano_maximo" => campo!(tamano_maximo, dos(v)),
            "sin_tamano_maximo" => campo!(sin_tamano_maximo, si(v)),
            "sin_foco" => campo!(sin_foco, si(v)),
            "sin_foco_del_raton" => campo!(sin_foco_del_raton, si(v)),
            "mantener_foco" => campo!(mantener_foco, si(v)),
            "atajos_suyos" => campo!(atajos_suyos, si(v)),
            "arrastrar" => campo!(arrastrar, si(v)),
            "recordar_tamano" => campo!(recordar_tamano, si(v)),
            "rueda" => campo!(rueda, por_mil(v)),
            "desplazamiento" => campo!(desplazamiento, por_mil(v)),
            "completa_como_pida" => campo!(completa_como_pida, si(v)),
            "ignorar" => campo!(ignorar, {
                let mut bits = 0;
                for p in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    bits |= match p {
                        "completa" => ignorar::COMPLETA,
                        "maximizar" => ignorar::MAXIMIZAR,
                        "enfocar" => ignorar::ENFOCAR,
                        "minimizar" => ignorar::MINIMIZAR,
                        _ => return Err(format!("«{}» no se puede ignorar: completa, maximizar, enfocar o minimizar", p)),
                    };
                }
                Ok::<_, String>(Some(bits))
            }),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Lo que `otra` tenga puesto reemplaza a lo de esta.
    pub fn sumar(&mut self, otra: &AspectoDeVentana) {
        macro_rules! campos {
            ($($c:ident),*) => { $( if otra.$c.is_some() { self.$c = otra.$c.clone(); } )* };
        }
        campos!(
            opacidad, opacidad_activa, opacidad_inactiva, opacidad_completa, opaca, transparencia, borde, borde_activo, borde_inactivo,
            radio, radio_potencia, sombra, resplandor, desenfoque, del_fondo, oscurecer, oscurecer_alrededor, sin_suavizar, animar,
            animacion, adornos, titulo, compartir, inmediata, variable, hdr, dibujar_oculta, confinar_puntero, enfocar_al_pedir,
            despierta, mantener_proporcion, tamano_minimo, tamano_maximo, sin_tamano_maximo, sin_foco, sin_foco_del_raton,
            mantener_foco, atajos_suyos, arrastrar, recordar_tamano, rueda, desplazamiento, completa_como_pida, ignorar, grupo_prohibido
        );
    }

    pub fn ignora(&self, bit: u8) -> bool {
        self.ignorar.is_some_and(|i| i & bit != 0)
    }
}

/// Lo que se decide una vez, al abrirse la ventana.
#[derive(Clone, Debug, Default)]
pub struct Estreno {
    pub flotante: Option<bool>,
    pub completa: Option<bool>,
    pub maximizada: Option<bool>,
    pub minimizada: Option<bool>,
    pub fijada: Option<bool>,
    pub seudo: Option<bool>,
    pub centrar: Option<bool>,
    pub lugar: Option<(Medida, Medida)>,
    pub en_el_raton: bool,
    pub tamano: Option<(Medida, Medida)>,
    pub ancho_de_columna: Option<i32>,
    pub sin_foco_inicial: Option<bool>,
    /// Milisegundos en que no se deja cerrar.
    pub no_cerrar: Option<u32>,
    pub contenido: Option<Contiene>,
    /// Adónde, y si va sin llevarse el foco.
    pub pantalla: Option<(String, bool)>,
    pub espacio: Option<(String, bool)>,
    /// `nuevo`, `siempre`, `bloqueado`, `prohibido`, `entrar`, `aparte`.
    pub grupo: Vec<String>,
}

impl Estreno {
    pub fn poner(&mut self, clave: &str, v: &str) -> Result<bool, String> {
        let destino = |v: &str| {
            let (d, callada) = v.strip_suffix(" sin_foco").map_or((v, false), |d| (d.trim(), true));
            Some((String::from(d), callada))
        };
        match clave {
            "flotante" => self.flotante = si(v)?,
            "completa" => self.completa = si(v)?,
            "maximizada" => self.maximizada = si(v)?,
            "minimizada" => self.minimizada = si(v)?,
            "fijada" => self.fijada = si(v)?,
            "seudo" => self.seudo = si(v)?,
            "centrar" => self.centrar = si(v)?,
            "lugar" if v == "raton" => self.en_el_raton = true,
            "lugar" => (self.lugar, self.en_el_raton) = (dos(v)?, false),
            "tamano" => self.tamano = dos(v)?,
            "ancho_de_columna" => self.ancho_de_columna = por_mil(v)?,
            "sin_foco_inicial" => self.sin_foco_inicial = si(v)?,
            "no_cerrar_por" => self.no_cerrar = entero(v, 0, 3_600_000)?.map(|n| n as u32),
            "contenido" => self.contenido = Some(Contiene::de(v).ok_or_else(|| format!("«{}» no vale: nada, foto, video o juego", v))?),
            "pantalla" => self.pantalla = destino(v),
            "espacio" => self.espacio = destino(v),
            "grupo" => {
                self.grupo.clear();
                for p in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    if !["nuevo", "siempre", "bloqueado", "prohibido", "entrar", "aparte"].contains(&p) {
                        return Err(format!("«{}» no vale: nuevo, siempre, bloqueado, prohibido, entrar o aparte", p));
                    }
                    self.grupo.push(String::from(p));
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn sumar(&mut self, otra: &Estreno) {
        macro_rules! campos {
            ($($c:ident),*) => { $( if otra.$c.is_some() { self.$c = otra.$c.clone(); } )* };
        }
        campos!(
            flotante, completa, maximizada, minimizada, fijada, seudo, centrar, lugar, tamano, ancho_de_columna, sin_foco_inicial,
            no_cerrar, contenido, pantalla, espacio
        );
        self.en_el_raton |= otra.en_el_raton;
        if !otra.grupo.is_empty() {
            self.grupo.clone_from(&otra.grupo);
        }
    }
}

// --- A quién se aplica --------------------------------------------------------------------

/// Lo que las reglas miran de una ventana.
#[derive(Clone, Copy, Debug)]
pub struct Datos<'a> {
    pub titulo: &'a str,
    pub titulo_inicial: &'a str,
    pub programa: &'a str,
    /// La de Linux de la que es; vacío, un programa de Nuvarok.
    pub distribucion: &'a str,
    pub etiquetas: &'a [String],
    pub contenido: Contiene,
    /// `3`, su nombre o `especial:NOMBRE`.
    pub espacio: &'a str,
    pub pantalla: &'a str,
    pub flotante: bool,
    pub completa: bool,
    pub maximizada: bool,
    pub fijada: bool,
    pub en_grupo: bool,
    pub foco: bool,
    pub dialogo: bool,
    pub sin_marco: bool,
    pub urgente: bool,
}

/// De texto: `si_titulo`…
const DE_TEXTO: [&str; 8] =
    ["si_titulo", "si_titulo_inicial", "si_programa", "si_distribucion", "si_etiqueta", "si_contenido", "si_espacio", "si_pantalla"];
/// De sí o no.
const DE_ESTADO: [&str; 9] =
    ["si_flotante", "si_completa", "si_maximizada", "si_fijada", "si_en_grupo", "si_foco", "si_dialogo", "si_sin_marco", "si_urgente"];

#[derive(Clone, Debug, Default)]
struct Criterios {
    textos: Vec<(usize, Patron)>,
    estados: Vec<(usize, bool)>,
}

impl Criterios {
    fn casan(&self, d: &Datos<'_>) -> bool {
        self.textos.iter().all(|(i, p)| match i {
            0 => p.casa(d.titulo),
            1 => p.casa(d.titulo_inicial),
            2 => p.casa(d.programa),
            3 => p.casa(if d.distribucion.is_empty() { "nuvarok" } else { d.distribucion }),
            // Al revés: que ninguna coincida.
            4 if p.al_reves => d.etiquetas.iter().all(|e| p.casa(e)),
            4 => d.etiquetas.iter().any(|e| p.casa(e)),
            5 => p.casa(d.contenido.nombre()),
            6 => p.casa(d.espacio),
            _ => p.casa(d.pantalla),
        }) && self.estados.iter().all(|(i, v)| {
            *v == match i {
                0 => d.flotante,
                1 => d.completa,
                2 => d.maximizada,
                3 => d.fijada,
                4 => d.en_grupo,
                5 => d.foco,
                6 => d.dialogo,
                7 => d.sin_marco,
                _ => d.urgente,
            }
        })
    }
}

#[derive(Clone, Debug, Default)]
struct Regla {
    si: Criterios,
    estreno: Estreno,
    aspecto: AspectoDeVentana,
    /// `+x` la pone, `-x` la quita y `x` la cambia.
    etiquetas: Vec<String>,
}

/// Las claves de efecto de `[regla.…]`, en el orden en que se leen.
const EFECTOS: [&str; 61] = [
    "flotante", "completa", "maximizada", "minimizada", "fijada", "seudo", "centrar", "lugar", "tamano", "ancho_de_columna",
    "sin_foco_inicial", "no_cerrar_por", "contenido", "pantalla", "espacio", "grupo", "opacidad", "opacidad_activa",
    "opacidad_inactiva", "opacidad_completa", "opaca", "transparencia", "borde", "borde_activo", "borde_inactivo", "radio",
    "radio_potencia", "sombra", "resplandor", "desenfoque", "desenfoque_del_fondo", "oscurecer", "oscurecer_alrededor",
    "sin_suavizar", "animar", "animacion", "adornos", "barra_de_titulo", "compartir", "inmediata", "refresco_variable", "hdr",
    "dibujar_oculta", "confinar_puntero", "enfocar_al_pedir", "impedir_inactividad", "mantener_proporcion", "tamano_minimo",
    "tamano_maximo", "sin_tamano_maximo", "sin_foco", "sin_foco_del_raton", "mantener_foco", "atajos_suyos", "arrastrar",
    "recordar_tamano", "rueda", "desplazamiento", "completa_como_pida", "ignorar", "etiquetas",
];

fn puesto<'a>(o: &Objeto<'a>, clave: &str) -> Option<&'a str> {
    o.texto(clave).map(str::trim).filter(|v| !v.is_empty())
}

fn criterios(o: &Objeto<'_>) -> Criterios {
    let mut c = Criterios::default();
    for (i, k) in DE_TEXTO.iter().enumerate() {
        if let Some(v) = puesto(o, k) {
            c.textos.push((i, Patron::de(v)));
        }
    }
    for (i, k) in DE_ESTADO.iter().enumerate() {
        if let Some(v) = puesto(o, k) {
            c.estados.push((i, v == "si"));
        }
    }
    c
}

/// Cambia las etiquetas de una ventana; `true` si algo cambió.
pub fn etiquetar(etiquetas: &mut Vec<String>, cambio: &str) -> bool {
    let (modo, nombre) = match cambio.split_at_checked(1) {
        Some(("+", n)) => ('+', n),
        Some(("-", n)) => ('-', n),
        _ => ('=', cambio),
    };
    let esta = etiquetas.iter().position(|e| e == nombre);
    match (modo, esta) {
        ('+', Some(_)) | ('-', None) => return false,
        (_, Some(i)) => drop(etiquetas.remove(i)),
        (_, None) if nombre.is_empty() || etiquetas.len() >= 32 => return false,
        (_, None) => etiquetas.push(nombre.chars().take(64).collect()),
    }
    true
}

// --- Los espacios y las pantallas -----------------------------------------------------------

/// Lo que cambia un espacio (o una pantalla) para lo que tiene dentro.
#[derive(Clone, Debug, Default)]
pub struct DeEspacio {
    pub nombre: Option<String>,
    /// La pantalla en que va.
    pub pantalla: Option<String>,
    /// Es el primero que muestra su pantalla.
    pub predeterminado: Option<bool>,
    pub persistente: Option<bool>,
    pub acomodo: Option<Clase>,
    pub separacion: Option<[i32; 4]>,
    pub margen: Option<[i32; 4]>,
    pub margen_flotantes: Option<[i32; 4]>,
    pub borde: Option<i32>,
    pub animacion: Option<Estilo>,
    /// Lo que se hace al entrar si está vacío.
    pub si_vacio: Option<String>,
    /// Claves de los acomodos que cambian aquí: `maestro.lado: arriba; …`.
    pub opciones: Vec<(String, String)>,
    /// Lo que cambia en sus ventanas.
    pub ventanas: AspectoDeVentana,
}

const DE_ESPACIO: [&str; 17] = [
    "nombre", "pantalla", "predeterminado", "persistente", "acomodo", "separacion", "margen", "margen_flotantes", "borde", "animacion",
    "si_vacio", "opciones", "redondeo", "sombra", "adornos", "barra_de_titulo", "con_borde",
];

impl DeEspacio {
    fn poner(&mut self, clave: &str, v: &str) -> Result<(), String> {
        let cuatro = |v: &str| lados(v).map(Some).ok_or_else(|| format!("«{}» no son medidas", v));
        match clave {
            "nombre" => self.nombre = Some(v.chars().take(64).collect()),
            "pantalla" => self.pantalla = Some(String::from(v)),
            "predeterminado" => self.predeterminado = si(v)?,
            "persistente" => self.persistente = si(v)?,
            "acomodo" => self.acomodo = Some(Clase::de(v).ok_or_else(|| format!("«{}» no es un acomodo", v))?),
            "separacion" => self.separacion = cuatro(v)?,
            "margen" => self.margen = cuatro(v)?,
            "margen_flotantes" => self.margen_flotantes = cuatro(v)?,
            "borde" => self.borde = entero(v, 0, 100)?,
            "animacion" => self.animacion = Some(Estilo::de(v).ok_or_else(|| format!("«{}» no es un estilo de animación", v))?),
            "si_vacio" => self.si_vacio = Some(String::from(v)),
            "opciones" => {
                for uno in v.split(';').map(str::trim).filter(|u| !u.is_empty()) {
                    let (k, x) = uno.split_once(':').ok_or_else(|| format!("«{}»: falta `clave: valor`", uno))?;
                    self.opciones.push((String::from(k.trim()), String::from(x.trim())));
                }
            }
            "redondeo" => self.ventanas.radio = if si(v)? == Some(false) { Some(0) } else { None },
            "sombra" => self.ventanas.sombra = si(v)?,
            "adornos" => self.ventanas.adornos = si(v)?,
            "barra_de_titulo" => self.ventanas.titulo = si(v)?,
            "con_borde" => self.borde = if si(v)? == Some(false) { Some(0) } else { self.borde },
            _ => {}
        }
        Ok(())
    }

    fn sumar(&mut self, otra: &DeEspacio) {
        macro_rules! campos {
            ($($c:ident),*) => { $( if otra.$c.is_some() { self.$c = otra.$c.clone(); } )* };
        }
        campos!(
            nombre, pantalla, predeterminado, persistente, acomodo, separacion, margen, margen_flotantes, borde, animacion, si_vacio
        );
        self.opciones.extend(otra.opciones.iter().cloned());
        self.ventanas.sumar(&otra.ventanas);
    }
}

/// Lo que las reglas miran de un espacio.
#[derive(Clone, Copy, Debug, Default)]
pub struct DatosDeEspacio<'a> {
    /// `3`, su nombre o `especial:NOMBRE`.
    pub nombre: &'a str,
    pub pantalla: &'a str,
    pub ventanas: usize,
    pub en_mosaico: usize,
    pub completa: bool,
}

#[derive(Clone, Debug)]
struct ReglaDeEspacio {
    objeto: String,
    /// Sin criterios, es la del espacio que se llama como ella.
    espacio: Option<Patron>,
    pantalla: Option<Patron>,
    ventanas: Option<(usize, usize)>,
    en_mosaico: Option<(usize, usize)>,
    completa: Option<bool>,
    efecto: DeEspacio,
}

impl ReglaDeEspacio {
    fn casa(&self, d: &DatosDeEspacio<'_>) -> bool {
        let entre = |r: Option<(usize, usize)>, n: usize| r.is_none_or(|(a, b)| (a..=b).contains(&n));
        let libre = self.espacio.is_none() && self.pantalla.is_none() && self.ventanas.is_none() && self.en_mosaico.is_none() && self.completa.is_none();
        if libre {
            return d.nombre.eq_ignore_ascii_case(&self.objeto) || es_especial(d.nombre, &self.objeto);
        }
        self.espacio.as_ref().is_none_or(|p| p.casa(d.nombre))
            && self.pantalla.as_ref().is_none_or(|p| p.casa(d.pantalla))
            && entre(self.ventanas, d.ventanas)
            && entre(self.en_mosaico, d.en_mosaico)
            && self.completa.is_none_or(|c| c == d.completa)
    }
}

/// `especial:notas` se escribe `[espacio.especial-notas]`.
fn es_especial(nombre: &str, objeto: &str) -> bool {
    match (nombre.strip_prefix("especial:"), objeto.strip_prefix("especial-")) {
        (Some(n), Some(o)) => n.eq_ignore_ascii_case(o),
        _ => false,
    }
}

/// `3` o `2-5`.
fn intervalo(v: &str) -> Option<(usize, usize)> {
    match v.split_once('-') {
        Some((a, "")) => Some((a.trim().parse().ok()?, usize::MAX)),
        Some((a, b)) => Some((a.trim().parse().ok()?, b.trim().parse().ok()?)),
        None => v.trim().parse().ok().map(|n| (n, n)),
    }
}

/// Lo que rige en un espacio, ya resuelto.
#[derive(Clone, Debug)]
pub struct Rige {
    /// Las reglas que lo formaron: si son las mismas, no se vuelve a hacer.
    firma: Vec<u16>,
    pub espacio: DeEspacio,
    pub op: Rc<Opciones>,
}

#[derive(Clone, Debug, Default)]
pub struct Reglas {
    ventanas: Vec<Regla>,
    espacios: Vec<ReglaDeEspacio>,
    monitores: Vec<(String, DeEspacio)>,
    /// Las claves de los acomodos, para leerlas con lo que cambie cada espacio.
    base: Vec<(String, String)>,
}

/// Las claves de los acomodos.
pub const DE_ACOMODOS: [&str; 34] = [
    "ventanas.proporcion_sola", "ventanas.proporcion_sola_tolerancia", "mosaico.lado_nuevo", "mosaico.conservar_division",
    "mosaico.division_lista", "mosaico.estirar_listo", "mosaico.preseleccion_fija", "mosaico.relacion", "mosaico.partir_activa",
    "mosaico.proporcion", "mosaico.proporcion_para", "mosaico.soltar_exacto", "maestro.divididas", "maestro.proporcion",
    "maestro.nueva", "maestro.nueva_arriba", "maestro.nueva_junto_a_la_activa", "maestro.lado", "maestro.centro_minimo",
    "maestro.centro_si_no", "maestro.estirar_listo", "maestro.soltar_en_el_punto", "maestro.siempre_en_su_lugar",
    "maestro.enfocar_al_cerrar", "columnas.una_llena", "columnas.ancho", "columnas.ajuste", "columnas.seguir_foco",
    "columnas.visible_minimo", "columnas.anchos", "columnas.foco_da_vuelta", "columnas.cambio_da_vuelta", "columnas.sentido",
    "rejilla.columnas",
];
const MAS_DE_ACOMODOS: [&str; 2] = ["rejilla.llenar", "rejilla.por_columnas"];

fn leer_espacio(o: &Objeto<'_>, quien: &str, problemas: &mut Vec<String>) -> DeEspacio {
    let mut e = DeEspacio::default();
    for k in DE_ESPACIO {
        if let Some(v) = puesto(o, k)
            && let Err(p) = e.poner(k, v)
        {
            problemas.push(format!("[{}] {}: {}", quien, k, p));
        }
    }
    e.opciones.retain(|(k, _)| {
        let hay = DE_ACOMODOS.contains(&k.as_str()) || MAS_DE_ACOMODOS.contains(&k.as_str());
        if !hay {
            problemas.push(format!("[{}] opciones: «{}» no es una clave de los acomodos", quien, k));
        }
        hay
    });
    e
}

impl Reglas {
    /// Las de la configuración, y lo que no se entendió.
    pub fn leer(a: &Ajustes, recursos: &mut Recursos) -> (Reglas, Vec<String>) {
        let mut yo = Reglas::default();
        let mut problemas = Vec::new();
        for n in a.objetos("regla").into_iter().take(512) {
            let o = a.objeto("regla", n, "");
            if puesto(&o, "activa") == Some("no") {
                continue;
            }
            let mut r = Regla { si: criterios(&o), ..Regla::default() };
            for k in EFECTOS {
                let Some(v) = puesto(&o, k) else { continue };
                if k == "etiquetas" {
                    r.etiquetas = v.split(',').map(|e| String::from(e.trim())).filter(|e| !e.is_empty()).collect();
                    continue;
                }
                let hecho = match r.estreno.poner(k, v) {
                    Ok(false) => r.aspecto.poner(k, v, recursos),
                    otro => otro,
                };
                if let Err(p) = hecho {
                    problemas.push(format!("[regla.{}] {}: {}", n, k, p));
                }
            }
            if r.estreno.grupo.iter().any(|g| g == "prohibido") {
                r.aspecto.grupo_prohibido = Some(true);
            }
            yo.ventanas.push(r);
        }
        for n in a.objetos("espacio").into_iter().take(256) {
            let o = a.objeto("espacio", n, "");
            let quien = format!("espacio.{}", n);
            let mut cuantas = |clave: &str| {
                let v = puesto(&o, clave)?;
                let r = intervalo(v);
                if r.is_none() {
                    problemas.push(format!("[{}] {}: «{}» no es `3`, `2-5` ni `2-`", quien, clave, v));
                }
                r
            };
            let (ventanas, en_mosaico) = (cuantas("si_ventanas"), cuantas("si_en_mosaico"));
            yo.espacios.push(ReglaDeEspacio {
                objeto: String::from(n),
                espacio: puesto(&o, "si_espacio").map(Patron::de),
                pantalla: puesto(&o, "si_pantalla").map(Patron::de),
                ventanas,
                en_mosaico,
                completa: puesto(&o, "si_completa").map(|v| v == "si"),
                efecto: leer_espacio(&o, &quien, &mut problemas),
            });
        }
        for n in a.objetos("monitor") {
            let e = leer_espacio(&a.objeto("monitor", n, ""), &format!("monitor.{}", n), &mut problemas);
            yo.monitores.push((String::from(n), e));
        }
        for k in DE_ACOMODOS.iter().chain(&MAS_DE_ACOMODOS) {
            if let Some(v) = a.texto(k) {
                yo.base.push((k.to_string(), String::from(v)));
            }
        }
        (yo, problemas)
    }

    /// Las que valen para esa ventana, en `en`, y lo que cambian, sobre `base`.
    pub fn aspecto(&self, d: &Datos<'_>, base: &AspectoDeVentana, en: &mut Vec<u16>) -> AspectoDeVentana {
        en.clear();
        let mut a = base.clone();
        for (i, r) in self.ventanas.iter().enumerate().filter(|(_, r)| r.si.casan(d)) {
            en.push(i as u16);
            a.sumar(&r.aspecto);
        }
        a
    }

    /// Solo cuáles valen, sin reservar nada si `en` ya tiene lugar.
    pub fn cuales(&self, d: &Datos<'_>, en: &mut Vec<u16>) {
        en.clear();
        en.extend(self.ventanas.iter().enumerate().filter(|(_, r)| r.si.casan(d)).map(|(i, _)| i as u16));
    }

    pub fn estreno(&self, d: &Datos<'_>) -> Estreno {
        let mut e = Estreno::default();
        self.ventanas.iter().filter(|r| r.si.casan(d)).for_each(|r| e.sumar(&r.estreno));
        e
    }

    /// Las etiquetas que ponen las reglas `nuevas` que antes no valían.
    pub fn etiquetas_de<'a>(&'a self, nuevas: &'a [u16], antes: &'a [u16]) -> impl Iterator<Item = &'a str> {
        nuevas
            .iter()
            .filter(move |n| !antes.contains(n))
            .filter_map(|n| self.ventanas.get(*n as usize))
            .flat_map(|r| r.etiquetas.iter().map(String::as_str))
    }

    pub fn hay_de_ventana(&self) -> bool {
        !self.ventanas.is_empty()
    }

    /// Los espacios con nombre y los numerados que las reglas quieren siempre, con
    /// lo que dicen; el nombre es como lo da `DatosDeEspacio`.
    pub fn persistentes(&self) -> impl Iterator<Item = (String, &DeEspacio)> {
        self.espacios
            .iter()
            .filter(|r| r.efecto.persistente == Some(true) && r.espacio.is_none())
            .map(|r| (r.objeto.strip_prefix("especial-").map_or_else(|| r.objeto.clone(), |n| format!("especial:{}", n)), &r.efecto))
    }

    /// El espacio con que empieza esa pantalla.
    pub fn predeterminado(&self, pantalla: &str) -> Option<&str> {
        self.espacios
            .iter()
            .find(|r| r.efecto.predeterminado == Some(true) && r.efecto.pantalla.as_deref().is_some_and(|p| Patron::de(p).casa(pantalla)))
            .map(|r| r.objeto.as_str())
    }

    /// Lo que rige en un espacio; `antes`, si ya es eso.
    pub fn regir(&self, d: &DatosDeEspacio<'_>, antes: Option<Rige>) -> Rige {
        let firma: Vec<u16> = self
            .monitores
            .iter()
            .enumerate()
            .filter(|(_, m)| m.0.eq_ignore_ascii_case(d.pantalla))
            .map(|(i, _)| i as u16 | 0x8000)
            .chain(self.espacios.iter().enumerate().filter(|(_, r)| r.casa(d)).map(|(i, _)| i as u16))
            .collect();
        if let Some(a) = antes.filter(|a| a.firma == firma) {
            return a;
        }
        let mut e = DeEspacio::default();
        for f in &firma {
            match f & 0x8000 {
                0 => e.sumar(&self.espacios[*f as usize].efecto),
                _ => e.sumar(&self.monitores[(*f & 0x7fff) as usize].1),
            }
        }
        let buscar = |clave: &str| {
            let propia = e.opciones.iter().rev().find(|o| o.0 == clave);
            propia.or_else(|| self.base.iter().find(|b| b.0 == clave)).map(|p| p.1.as_str())
        };
        let op = Rc::new(Opciones::de(&buscar));
        Rige { firma, espacio: e, op }
    }

    /// Lo que se muestra de las reglas de espacio.
    pub fn de_espacios(&self) -> impl Iterator<Item = (&str, &DeEspacio)> {
        self.espacios.iter().map(|r| (r.objeto.as_str(), &r.efecto))
    }
}

/// El lugar de una flotante dentro de `area` según su regla.
pub fn colocar(e: &Estreno, area: Rect, puntero: (i32, i32), mut r: Rect) -> Rect {
    if let Some((w, h)) = e.tamano {
        r.ancho = w.en(area.ancho, 0).clamp(20, 16_384);
        r.alto = h.en(area.alto, 0).clamp(20, 16_384);
    }
    if e.tamano.is_some() || e.centrar == Some(true) {
        (r.x, r.y) = (area.x + (area.ancho - r.ancho) / 2, area.y + (area.alto - r.alto) / 2);
    }
    if let Some((x, y)) = e.lugar {
        (r.x, r.y) = (area.x + x.en(area.ancho, r.ancho), area.y + y.en(area.alto, r.alto));
    }
    if e.en_el_raton {
        r.x = (puntero.0 - r.ancho / 2).clamp(area.x, (area.derecha() - r.ancho).max(area.x));
        r.y = (puntero.1 - r.alto / 2).clamp(area.y, (area.abajo() - r.alto).max(area.y));
    }
    r
}
