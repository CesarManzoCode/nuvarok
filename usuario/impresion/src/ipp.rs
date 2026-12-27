//! IPP (RFC 8010, RFC 8011): 1.1 y 2.0, sobre HTTP, TLS o un canal USB. Se usan las
//! operaciones que toda impresora debe tener (`Get-Printer-Attributes`,
//! `Print-Job`, `Get-Job-Attributes`, `Cancel-Job`) y las capacidades de PWG Raster
//! (PWG 5102.4) y AirPrint (`urf-supported`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use impresion_formatos::{Calidad, Duplex, Opciones, Reverso};
use nv::sinc::Mutex;
use nv::tiempo::Duracion;

use crate::autenticar::{Credencial, Reto, leer_reto};
use crate::documento::Salida;
use crate::flujo::{Flujo, PLAZO_LARGO};
use crate::http;

const OP_IMPRIMIR: u16 = 0x0002;
const OP_CANCELAR: u16 = 0x0008;
const OP_TRABAJO: u16 = 0x0009;
const OP_IMPRESORA: u16 = 0x000B;

const GRUPO_OPERACION: u8 = 0x01;
const GRUPO_TRABAJO: u8 = 0x02;
const FIN: u8 = 0x03;
const GRUPO_IMPRESORA: u8 = 0x04;

const ENTERO: u8 = 0x21;
const BOOLEANO: u8 = 0x22;
const ENUMERADO: u8 = 0x23;
const RESOLUCION: u8 = 0x32;
const RANGO: u8 = 0x33;
const TEXTO_CON_IDIOMA: u8 = 0x35;
const NOMBRE_CON_IDIOMA: u8 = 0x36;
const TEXTO: u8 = 0x41;
const NOMBRE: u8 = 0x42;
const CLAVE: u8 = 0x44;
const URI: u8 = 0x45;
const JUEGO: u8 = 0x47;
const IDIOMA: u8 = 0x48;
const TIPO: u8 = 0x49;

const TOPE_RESPUESTA: usize = 4 << 20;
const MAX_ATRIBUTOS: usize = 8192;

#[derive(Clone, Debug)]
pub enum Valor {
    Entero(i32),
    Booleano(bool),
    Texto(String),
    /// Horizontal, vertical y unidad (3 puntos por pulgada, 4 por centímetro).
    Resolucion(i32, i32, u8),
    Rango(i32, i32),
    Otro,
}

pub struct Atributo {
    pub grupo: u8,
    pub nombre: String,
    pub valores: Vec<Valor>,
}

/// Lo que contestó el equipo.
pub struct Respuesta {
    pub estado: u16,
    pub atributos: Vec<Atributo>,
}

impl Respuesta {
    fn buscar(&self, grupo: u8, nombre: &str) -> &[Valor] {
        self.atributos.iter().find(|a| a.grupo == grupo && a.nombre == nombre).map_or(&[], |a| a.valores.as_slice())
    }

    fn textos(&self, grupo: u8, nombre: &str) -> Vec<String> {
        self.buscar(grupo, nombre)
            .iter()
            .filter_map(|v| match v {
                Valor::Texto(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn texto(&self, grupo: u8, nombre: &str) -> String {
        self.textos(grupo, nombre).join(", ")
    }

    fn entero(&self, grupo: u8, nombre: &str) -> Option<i32> {
        match self.buscar(grupo, nombre).first() {
            Some(Valor::Entero(n)) => Some(*n),
            _ => None,
        }
    }

    fn enteros(&self, grupo: u8, nombre: &str) -> Vec<i32> {
        self.buscar(grupo, nombre)
            .iter()
            .filter_map(|v| match v {
                Valor::Entero(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    fn comprobar(self) -> Result<Respuesta, String> {
        if self.estado < 0x0100 {
            return Ok(self);
        }
        let que = match self.estado {
            0x0400 => "pedido mal formado",
            0x0401 => "prohibido",
            0x0402 => "pide identificarse",
            0x0403 => "no autorizado",
            0x0404 => "no es posible ahora",
            0x0406 => "no existe",
            0x0408 => "el documento es demasiado grande",
            0x040A => "no admite ese formato de documento",
            0x040B => "no admite alguna opción",
            0x0411 => "el documento está mal formado",
            0x0500 => "fallo interno del equipo",
            0x0501 => "no hace esa operación",
            0x0502 => "no disponible",
            0x0503 => "no habla esa versión de IPP",
            0x0504 => "fallo del aparato",
            0x0505 => "fallo pasajero",
            0x0506 => "no está aceptando trabajos",
            0x0507 => "ocupada",
            0x0508 => "el trabajo se canceló",
            _ => "rechazado",
        };
        let detalle = self.texto(GRUPO_OPERACION, "status-message");
        Err(if detalle.is_empty() {
            format!("la impresora contestó {:#06x}: {}", self.estado, que)
        } else {
            format!("la impresora contestó {:#06x}: {} ({})", self.estado, que, detalle)
        })
    }
}

struct Peticion(Vec<u8>);

impl Peticion {
    fn nueva(version: (u8, u8), operacion: u16) -> Peticion {
        let mut b = alloc::vec![version.0, version.1];
        b.extend_from_slice(&operacion.to_be_bytes());
        b.extend_from_slice(&1u32.to_be_bytes());
        Peticion(b)
    }

    fn grupo(&mut self, g: u8) {
        self.0.push(g);
    }

    fn atributo(&mut self, tipo: u8, nombre: &str, valor: &[u8]) {
        // Los largos van en 16 bits; lo propio nunca se acerca, lo ajeno se recorta.
        let valor = &valor[..valor.len().min(1023)];
        self.0.push(tipo);
        self.0.extend_from_slice(&(nombre.len() as u16).to_be_bytes());
        self.0.extend_from_slice(nombre.as_bytes());
        self.0.extend_from_slice(&(valor.len() as u16).to_be_bytes());
        self.0.extend_from_slice(valor);
    }
}

fn tomar<'a>(datos: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    let (ya, resto) = datos.split_at_checked(n).ok_or_else(|| String::from("respuesta IPP cortada"))?;
    *datos = resto;
    Ok(ya)
}

fn largo(datos: &mut &[u8]) -> Result<usize, String> {
    let b = tomar(datos, 2)?;
    Ok(usize::from(u16::from_be_bytes([b[0], b[1]])))
}

fn i32_de(b: &[u8]) -> Option<i32> {
    b.first_chunk::<4>().map(|c| i32::from_be_bytes(*c))
}

fn valor(tipo: u8, b: &[u8]) -> Valor {
    match tipo {
        ENTERO | ENUMERADO => i32_de(b).map_or(Valor::Otro, Valor::Entero),
        BOOLEANO => b.first().map_or(Valor::Otro, |&v| Valor::Booleano(v != 0)),
        RESOLUCION => match (i32_de(b), b.get(4..).and_then(i32_de), b.get(8)) {
            (Some(x), Some(y), Some(&u)) => Valor::Resolucion(x, y, u),
            _ => Valor::Otro,
        },
        RANGO => match (i32_de(b), b.get(4..).and_then(i32_de)) {
            (Some(a), Some(z)) => Valor::Rango(a, z),
            _ => Valor::Otro,
        },
        TEXTO_CON_IDIOMA | NOMBRE_CON_IDIOMA => {
            // Idioma con su largo y después el texto con el suyo.
            let mut r = b;
            let texto = largo(&mut r).and_then(|n| tomar(&mut r, n)).and_then(|_| largo(&mut r)).and_then(|n| tomar(&mut r, n));
            texto.map_or(Valor::Otro, |t| Valor::Texto(String::from_utf8_lossy(t).into_owned()))
        }
        0x40..=0x5F => Valor::Texto(String::from_utf8_lossy(b).into_owned()),
        _ => Valor::Otro,
    }
}

fn leer(datos: &[u8]) -> Result<Respuesta, String> {
    let mut r = datos;
    let cabecera = tomar(&mut r, 8)?;
    let estado = u16::from_be_bytes([cabecera[2], cabecera[3]]);
    let mut atributos: Vec<Atributo> = Vec::new();
    let mut grupo = 0;
    let mut valores = 0usize;
    loop {
        let etiqueta = tomar(&mut r, 1)?[0];
        if etiqueta == FIN {
            break;
        }
        // Las menores de 0x10 abren un grupo.
        if etiqueta < 0x10 {
            grupo = etiqueta;
            continue;
        }
        let n = largo(&mut r)?;
        let nombre = tomar(&mut r, n)?;
        let n = largo(&mut r)?;
        let v = valor(etiqueta, tomar(&mut r, n)?);
        valores += 1;
        if valores > MAX_ATRIBUTOS {
            return Err(String::from("respuesta IPP con demasiados atributos"));
        }
        if !nombre.is_empty() {
            atributos.push(Atributo { grupo, nombre: String::from_utf8_lossy(nombre).into_owned(), valores: alloc::vec![v] });
        } else if let Some(a) = atributos.last_mut() {
            // Sin nombre: otro valor del anterior (o el interior de una colección).
            a.valores.push(v);
        }
    }
    Ok(Respuesta { estado, atributos })
}

/// Por dónde se llega a una impresora IPP.
pub struct Puerta {
    pub abrir: Box<dyn Fn() -> Result<Box<dyn Flujo>, String> + Send>,
    /// El valor de `Host`.
    pub equipo: String,
    pub ruta: String,
    /// El `printer-uri` que se manda.
    pub uri: String,
    /// Si la conexión se cierra al terminar cada pedido.
    pub cerrar: bool,
    pub clave: Option<Credencial>,
    /// Lo que el equipo pidió la última vez, para mandarlo de antemano.
    pub reto: Mutex<Option<Reto>>,
}

impl Puerta {
    /// El usuario con que se presenta un trabajo.
    pub fn usuario(&self) -> &[u8] {
        self.clave.as_ref().map(|c| c.usuario.as_bytes()).filter(|u| !u.is_empty()).unwrap_or(b"usuario")
    }

    /// Un pedido HTTP a este equipo. Si contesta 401 y hay usuario y clave, se
    /// repite con ellos (el cuerpo se vuelve a generar).
    #[allow(clippy::too_many_arguments)]
    pub fn pedir_http(
        &self,
        metodo: &str,
        ruta: &str,
        tipo: Option<&str>,
        tope: usize,
        plazo: Option<Duracion>,
        mut cuerpo: Option<&mut http::Escritor<'_>>,
    ) -> Result<http::Respuesta, String> {
        // La primera vez, el reto; otra si solo había caducado.
        for _ in 0..3 {
            let mut flujo = (self.abrir)()?;
            if let Some(p) = plazo {
                flujo.plazo(p);
            }
            let autorizacion = match (&self.clave, self.reto.tomar().as_mut()) {
                (Some(c), Some(r)) => Some(r.autorizacion(c, metodo, ruta)?),
                _ => None,
            };
            let pedido = http::Pedido {
                metodo,
                equipo: &self.equipo,
                ruta,
                tipo,
                cerrar: self.cerrar,
                tope,
                autorizacion: autorizacion.as_deref(),
            };
            let r = match cuerpo.as_mut() {
                Some(c) => http::pedir(flujo.as_mut(), &pedido, Some(&mut **c))?,
                None => http::pedir(flujo.as_mut(), &pedido, None)?,
            };
            if r.codigo != 401 {
                return Ok(r);
            }
            let Some((reto, caducado)) = leer_reto(r.cabeceras_de("WWW-Authenticate")) else {
                return Err(String::from("el equipo pide una autorización que no se sabe dar (HTTP 401)"));
            };
            if self.clave.is_none() {
                return Err(String::from("el equipo pide usuario y clave: «ajustar <nombre> usuario=… clave=…»"));
            }
            if autorizacion.is_some() && !caducado {
                return Err(String::from("el equipo rechazó el usuario o la clave (HTTP 401)"));
            }
            *self.reto.tomar() = Some(reto);
        }
        Err(String::from("el equipo sigue pidiendo autorización (HTTP 401)"))
    }

    fn enviar(&self, peticion: Peticion, documento: Option<&mut http::Escritor<'_>>) -> Result<Respuesta, String> {
        // Una impresora sin papel deja de aceptar datos hasta que se le pone.
        let plazo = documento.is_some().then_some(PLAZO_LARGO);
        let cabeza = peticion.0;
        let mut documento = documento;
        let mut escribir = |salida: &mut dyn Salida| -> Result<(), String> {
            salida.poner(&cabeza)?;
            match documento.as_mut() {
                Some(d) => d(salida),
                None => Ok(()),
            }
        };
        let r = self.pedir_http("POST", &self.ruta, Some("application/ipp"), TOPE_RESPUESTA, plazo, Some(&mut escribir))?;
        if r.codigo != 200 {
            return Err(match r.codigo {
                404 => format!("la impresora no tiene la ruta «{}» (HTTP 404)", self.ruta),
                426 => String::from("la impresora exige conexión cifrada (HTTP 426): use ipps://"),
                c => format!("la impresora contestó HTTP {}", c),
            });
        }
        leer(&r.cuerpo.junto(TOPE_RESPUESTA)?)
    }

    fn pedir(&self, version: (u8, u8), operacion: u16) -> Peticion {
        let mut p = Peticion::nueva(version, operacion);
        p.grupo(GRUPO_OPERACION);
        p.atributo(JUEGO, "attributes-charset", b"utf-8");
        p.atributo(IDIOMA, "attributes-natural-language", b"es");
        p.atributo(URI, "printer-uri", self.uri.as_bytes());
        p
    }
}

/// Lo que una impresora IPP dice que sabe hacer.
#[derive(Clone, Debug, Default)]
pub struct Capacidades {
    pub version: (u8, u8),
    pub modelo: String,
    pub formatos: Vec<String>,
    pub color: bool,
    pub duplex: bool,
    pub papeles: Vec<String>,
    pub ppp_pwg: Vec<u32>,
    pub tipos_pwg: Vec<String>,
    pub reverso_pwg: Reverso,
    pub ppp_urf: Vec<u32>,
    pub reverso_urf: Reverso,
    pub copias_maximas: u32,
    pub tiene_modo_color: bool,
}

impl Capacidades {
    pub fn admite(&self, tipo: &str) -> bool {
        self.formatos.iter().any(|f| f.eq_ignore_ascii_case(tipo))
    }
}

/// El estado de la impresora en este momento.
pub struct Estado {
    pub texto: String,
    pub capacidades: Capacidades,
}

fn nombre_estado(n: Option<i32>) -> &'static str {
    match n {
        Some(3) => "libre",
        Some(4) => "imprimiendo",
        Some(5) => "detenida",
        _ => "desconocido",
    }
}

/// Un motivo de `printer-state-reasons` en palabras, con su gravedad.
pub fn motivo(clave: &str) -> String {
    let (base, gravedad) = [("-error", " (error)"), ("-warning", " (aviso)"), ("-report", "")]
        .iter()
        .find_map(|(sufijo, g)| clave.strip_suffix(sufijo).map(|b| (b, *g)))
        .unwrap_or((clave, ""));
    let texto = match base {
        "none" => "sin novedad",
        "media-jam" => "papel atascado",
        "media-empty" => "bandeja sin papel",
        "media-needed" => "falta papel",
        "media-low" => "queda poco papel",
        "marker-supply-empty" => "sin tinta o tóner",
        "marker-supply-low" => "queda poca tinta o tóner",
        "marker-waste-full" => "depósito de desecho lleno",
        "marker-waste-almost-full" => "depósito de desecho casi lleno",
        "toner-empty" => "sin tóner",
        "toner-low" => "queda poco tóner",
        "developer-empty" => "sin revelador",
        "developer-low" => "queda poco revelador",
        "cover-open" => "tapa abierta",
        "door-open" => "puerta abierta",
        "interlock-open" => "seguro abierto",
        "input-tray-missing" => "falta una bandeja de entrada",
        "output-tray-missing" => "falta una bandeja de salida",
        "output-area-full" => "salida llena",
        "output-area-almost-full" => "salida casi llena",
        "opc-life-over" => "tambor agotado",
        "opc-near-eol" => "tambor por agotarse",
        "fuser-over-temp" => "fusor demasiado caliente",
        "fuser-under-temp" => "fusor frío",
        "paused" | "moving-to-paused" => "en pausa",
        "shutdown" => "apagada",
        "spool-area-full" => "sin sitio para más trabajos",
        "timed-out" => "no responde",
        _ => return format!("{}{}", base, gravedad),
    };
    format!("{}{}", texto, gravedad)
}

fn resoluciones(valores: &[Valor]) -> Vec<u32> {
    valores
        .iter()
        .filter_map(|v| match v {
            // Solo las cuadradas, en puntos por pulgada.
            Valor::Resolucion(x, y, 3) if x == y => u32::try_from(*x).ok().filter(|&n| n > 0),
            _ => None,
        })
        .collect()
}

fn capacidades(r: &Respuesta, version: (u8, u8)) -> Capacidades {
    let g = GRUPO_IMPRESORA;
    let formatos = r.textos(g, "document-format-supported");
    let urf = r.textos(g, "urf-supported");
    // `RS300-600`: las resoluciones; `DM1`…`DM4`: cómo va el reverso.
    let ppp_urf = urf
        .iter()
        .find_map(|v| v.strip_prefix("RS"))
        .map(|v| v.split('-').filter_map(|n| n.parse().ok()).collect())
        .unwrap_or_default();
    let dm = urf.iter().find_map(|v| v.strip_prefix("DM"));
    let reverso_urf = match dm {
        Some("2") => Reverso::Volteado,
        Some("3") => Reverso::Girado,
        Some("4") => Reverso::VolteoManual,
        _ => Reverso::Normal,
    };
    let reverso_pwg = match r.texto(g, "pwg-raster-document-sheet-back").as_str() {
        "flipped" => Reverso::Volteado,
        "rotated" => Reverso::Girado,
        "manual-tumble" => Reverso::VolteoManual,
        _ => Reverso::Normal,
    };
    let copias_maximas = match r.buscar(g, "copies-supported").first() {
        Some(Valor::Rango(_, z)) => u32::try_from(*z).unwrap_or(1),
        Some(Valor::Entero(n)) => u32::try_from(*n).unwrap_or(1),
        _ => 1,
    };
    Capacidades {
        version,
        modelo: r.texto(g, "printer-make-and-model"),
        color: matches!(r.buscar(g, "color-supported").first(), Some(Valor::Booleano(true))),
        duplex: r.textos(g, "sides-supported").iter().any(|s| s.starts_with("two-sided")),
        papeles: r.textos(g, "media-supported"),
        ppp_pwg: resoluciones(r.buscar(g, "pwg-raster-document-resolution-supported")),
        tipos_pwg: r.textos(g, "pwg-raster-document-type-supported"),
        reverso_pwg,
        ppp_urf,
        reverso_urf,
        copias_maximas: copias_maximas.max(1),
        tiene_modo_color: !r.buscar(g, "print-color-mode-supported").is_empty(),
        formatos,
    }
}

/// Pide todo sobre la impresora, en IPP 2.0 o, si no lo habla, en 1.1.
pub fn consultar(puerta: &Puerta) -> Result<Estado, String> {
    let mut version = (2, 0);
    let r = loop {
        let mut p = puerta.pedir(version, OP_IMPRESORA);
        p.atributo(NOMBRE, "requesting-user-name", puerta.usuario());
        p.atributo(CLAVE, "requested-attributes", b"all");
        p.0.push(FIN);
        let r = puerta.enviar(p, None)?;
        if r.estado == 0x0503 && version == (2, 0) {
            version = (1, 1);
            continue;
        }
        break r.comprobar()?;
    };
    let g = GRUPO_IMPRESORA;
    let c = capacidades(&r, version);
    let mut texto = format!("modelo: {}\nestado: {}\n", c.modelo, nombre_estado(r.entero(g, "printer-state")));
    let motivos: Vec<String> = r.textos(g, "printer-state-reasons").iter().map(|m| motivo(m)).collect();
    if !motivos.is_empty() {
        texto.push_str(&format!("motivos: {}\n", motivos.join(", ")));
    }
    let mensaje = r.texto(g, "printer-state-message");
    if !mensaje.is_empty() {
        texto.push_str(&format!("dice: {}\n", mensaje));
    }
    let nombres = r.textos(g, "marker-names");
    let niveles = r.enteros(g, "marker-levels");
    for (i, nombre) in nombres.iter().enumerate() {
        // Un nivel negativo: la impresora no sabe cuánto queda.
        match niveles.get(i) {
            Some(n) if (0..=100).contains(n) => texto.push_str(&format!("consumible {}: {} %\n", nombre, n)),
            _ => texto.push_str(&format!("consumible {}: nivel desconocido\n", nombre)),
        }
    }
    texto.push_str(&format!(
        "color: {}\ndoble cara: {}\nformatos: {}\nIPP: {}.{}\n",
        if c.color { "sí" } else { "no" },
        if c.duplex { "sí" } else { "no" },
        c.formatos.join(" "),
        version.0,
        version.1
    ));
    let papeles = c.papeles.join(" ");
    if !papeles.is_empty() {
        texto.push_str(&format!("papeles: {}\n", papeles));
    }
    Ok(Estado { texto, capacidades: c })
}

/// Manda un documento (lo que escriba `documento`) y devuelve el número que le puso
/// la impresora.
pub fn imprimir(
    puerta: &Puerta,
    c: &Capacidades,
    titulo: &str,
    tipo: &str,
    opciones: &Opciones,
    copias: u16,
    documento: &mut http::Escritor<'_>,
) -> Result<i32, String> {
    let mut p = puerta.pedir(c.version, OP_IMPRIMIR);
    p.atributo(NOMBRE, "requesting-user-name", puerta.usuario());
    p.atributo(NOMBRE, "job-name", titulo.as_bytes());
    p.atributo(TIPO, "document-format", tipo.as_bytes());
    p.grupo(GRUPO_TRABAJO);
    if copias > 1 {
        p.atributo(ENTERO, "copies", &i32::from(copias).to_be_bytes());
    }
    if c.duplex {
        let lados = match opciones.duplex {
            Duplex::Una => "one-sided",
            Duplex::BordeLargo => "two-sided-long-edge",
            Duplex::BordeCorto => "two-sided-short-edge",
        };
        p.atributo(CLAVE, "sides", lados.as_bytes());
    }
    let papel = opciones.papel.pwg().to_string();
    if c.papeles.iter().any(|m| *m == papel) {
        p.atributo(CLAVE, "media", papel.as_bytes());
    }
    if c.tiene_modo_color {
        p.atributo(CLAVE, "print-color-mode", if opciones.color { b"color" } else { b"monochrome" });
    }
    let calidad: i32 = match opciones.calidad {
        Calidad::Borrador => 3,
        Calidad::Normal => 4,
        Calidad::Alta => 5,
    };
    p.atributo(ENUMERADO, "print-quality", &calidad.to_be_bytes());
    p.0.push(FIN);
    let r = puerta.enviar(p, Some(documento))?.comprobar()?;
    r.entero(GRUPO_TRABAJO, "job-id").ok_or_else(|| String::from("la impresora aceptó el documento sin decir su número de trabajo"))
}

/// En qué quedó un trabajo dentro de la impresora.
pub enum Progreso {
    EnCurso(String),
    Terminado,
    Fallado(String),
}

pub fn progreso(puerta: &Puerta, c: &Capacidades, trabajo: i32) -> Result<Progreso, String> {
    let mut p = puerta.pedir(c.version, OP_TRABAJO);
    p.atributo(ENTERO, "job-id", &trabajo.to_be_bytes());
    p.atributo(NOMBRE, "requesting-user-name", puerta.usuario());
    p.0.push(FIN);
    let r = puerta.enviar(p, None)?;
    // Muchas olvidan un trabajo en cuanto lo terminan.
    if r.estado == 0x0406 || r.estado == 0x0407 {
        return Ok(Progreso::Terminado);
    }
    let r = r.comprobar()?;
    let motivos = r.textos(GRUPO_TRABAJO, "job-state-reasons").join(", ");
    Ok(match r.entero(GRUPO_TRABAJO, "job-state") {
        Some(9) => Progreso::Terminado,
        Some(7) => Progreso::Fallado(format!("cancelado en la impresora ({})", motivos)),
        Some(8) => Progreso::Fallado(format!("la impresora lo abortó ({})", motivos)),
        Some(4) => Progreso::EnCurso(String::from("retenido en la impresora")),
        Some(6) => Progreso::EnCurso(format!("detenido en la impresora ({})", motivos)),
        _ => Progreso::EnCurso(String::from("en la impresora")),
    })
}

pub fn cancelar(puerta: &Puerta, c: &Capacidades, trabajo: i32) -> Result<(), String> {
    let mut p = puerta.pedir(c.version, OP_CANCELAR);
    p.atributo(ENTERO, "job-id", &trabajo.to_be_bytes());
    p.atributo(NOMBRE, "requesting-user-name", puerta.usuario());
    p.0.push(FIN);
    puerta.enviar(p, None)?.comprobar().map(|_| ())
}
