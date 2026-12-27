//! El cliente del protocolo de red de SANE (un `saned` en otra máquina, puerto
//! 6566): llamadas con palabras de 32 bits en orden de red y los datos de la imagen
//! por una segunda conexión.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use red::cliente::Cliente as Red;

use super::{Ajustes, Entregar, Fuente, Modo, resolucion};
use crate::autenticar::{Credencial, clave_sane};
use crate::documento::Documento;
use crate::flujo::{Flujo, PLAZO_LARGO, TcpFlujo};
use crate::uri::Uri;

/// `SANE_VERSION_CODE(1, 0, 3)`: la versión 3 del protocolo.
const VERSION: u32 = 1 << 24 | 3;

const INIT: u32 = 0;
const APARATOS: u32 = 1;
const ABRIR: u32 = 2;
const OPCIONES: u32 = 4;
const OPCION: u32 = 5;
const PARAMETROS: u32 = 6;
const EMPEZAR: u32 = 7;
const CANCELAR: u32 = 8;
const AUTORIZAR: u32 = 9;
const SALIR: u32 = 10;

const BIEN: u32 = 0;
const SIN_DOCUMENTOS: u32 = 7;

const TIPO_BOOL: u32 = 0;
const TIPO_ENTERO: u32 = 1;
const TIPO_FIJO: u32 = 2;
const TIPO_TEXTO: u32 = 3;

const RESTRICCION_RANGO: u32 = 1;
const RESTRICCION_PALABRAS: u32 = 2;
const RESTRICCION_TEXTOS: u32 = 3;

const FIJAR: u32 = 1;
const CAP_ELEGIBLE: u32 = 1;
const CAP_INACTIVA: u32 = 1 << 5;
const UNIDAD_MM: u32 = 3;

const MARCO_GRIS: u32 = 0;
const MARCO_RGB: u32 = 1;
const MARCO_ROJO: u32 = 2;
const MARCO_AZUL: u32 = 4;

const MAX_CADENA: usize = 4096;
const MAX_LISTA: usize = 1024;
const MAX_PAGINAS: usize = 1000;

fn motivo(estado: u32) -> &'static str {
    match estado {
        1 => "operación no admitida",
        2 => "cancelado",
        3 => "el escáner está ocupado",
        4 => "dato no válido o el escáner no existe",
        5 => "no hay más datos",
        6 => "el alimentador está atascado",
        7 => "el alimentador no tiene papel",
        8 => "la tapa está abierta",
        9 => "fallo de entrada o salida en el escáner",
        10 => "el servidor se quedó sin memoria",
        11 => "acceso denegado",
        _ => "fallo desconocido",
    }
}

fn comprobar(estado: u32, que: &str) -> Result<(), String> {
    if estado == BIEN { Ok(()) } else { Err(format!("{}: {}", que, motivo(estado))) }
}

/// Lo que se manda en una llamada.
#[derive(Default)]
struct Llamada(Vec<u8>);

impl Llamada {
    fn nueva(numero: u32) -> Llamada {
        Llamada::default().palabra(numero)
    }

    fn palabra(mut self, v: u32) -> Llamada {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    /// Una cadena: su largo con el cero final y sus bytes.
    fn cadena(mut self, s: &[u8]) -> Llamada {
        self = self.palabra(s.len() as u32 + 1);
        self.0.extend_from_slice(s);
        self.0.push(0);
        self
    }
}

struct Conexion {
    flujo: TcpFlujo,
}

impl Conexion {
    fn exacto(&mut self, destino: &mut [u8]) -> Result<(), String> {
        let mut hecho = 0;
        while hecho < destino.len() {
            let n = self.flujo.leer(&mut destino[hecho..])?;
            if n == 0 {
                return Err(String::from("el servidor SANE cerró la conexión"));
            }
            hecho += n;
        }
        Ok(())
    }

    fn palabra(&mut self) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.exacto(&mut b)?;
        Ok(u32::from_be_bytes(b))
    }

    fn cuantos(&mut self) -> Result<usize, String> {
        let n = self.palabra()? as usize;
        if n > MAX_LISTA {
            return Err(String::from("el servidor SANE mandó una lista desmesurada"));
        }
        Ok(n)
    }

    /// Cadena; la de largo 0 es la nula y sale vacía.
    fn cadena(&mut self) -> Result<String, String> {
        let n = self.palabra()? as usize;
        if n > MAX_CADENA {
            return Err(String::from("el servidor SANE mandó una cadena desmesurada"));
        }
        let mut b = alloc::vec![0; n];
        self.exacto(&mut b)?;
        let fin = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        // ISO 8859-1.
        Ok(b[..fin].iter().map(|&c| char::from(c)).collect())
    }

    fn llamar(&mut self, llamada: Llamada) -> Result<(), String> {
        self.flujo.escribir(&llamada.0)
    }

    /// El servidor pide permiso para `recurso` en mitad de una respuesta: se le
    /// manda y vuelve a contestar la llamada que estaba haciendo.
    fn autorizar(&mut self, recurso: &str, clave: Option<&Credencial>) -> Result<(), String> {
        let Some(c) = clave else {
            return Err(String::from("el escáner pide usuario y clave: «ajustar <nombre> usuario=… clave=…»"));
        };
        let permiso = clave_sane(recurso, &c.clave);
        self.llamar(
            Llamada::nueva(AUTORIZAR).cadena(&latin1(recurso)).cadena(&latin1(&c.usuario)).cadena(&latin1(&permiso)),
        )?;
        self.palabra()?;
        Ok(())
    }

    /// Conecta y saluda.
    fn abrir(red: &Red, uri: &Uri, usuario: &str) -> Result<Conexion, String> {
        let mut c = Conexion { flujo: TcpFlujo::conectar(red, &uri.equipo, uri.puerto)? };
        c.llamar(Llamada::nueva(INIT).palabra(VERSION).cadena(&latin1(usuario)))?;
        let estado = c.palabra()?;
        c.palabra()?;
        comprobar(estado, "saludar al servidor SANE")?;
        Ok(c)
    }

    fn aparatos(&mut self) -> Result<Vec<(String, String)>, String> {
        self.llamar(Llamada::nueva(APARATOS))?;
        let estado = self.palabra()?;
        let n = self.cuantos()?;
        let mut v = Vec::new();
        for _ in 0..n {
            // Cada elemento es un puntero: distinto de 0, nulo.
            if self.palabra()? != 0 {
                continue;
            }
            let nombre = self.cadena()?;
            let marca = self.cadena()?;
            let modelo = self.cadena()?;
            self.cadena()?;
            v.push((nombre, format!("{} {}", marca, modelo)));
        }
        comprobar(estado, "pedir los escáneres")?;
        Ok(v)
    }
}

/// Los escáneres que ofrece el servidor: `(nombre, marca y modelo)`.
pub fn aparatos(red: &Red, uri: &Uri) -> Result<Vec<(String, String)>, String> {
    let mut c = Conexion::abrir(red, uri, "usuario")?;
    let v = c.aparatos();
    let _ = c.llamar(Llamada::nueva(SALIR));
    v
}

enum Restriccion {
    Ninguna,
    Rango(u32, u32),
    Palabras(Vec<u32>),
    Textos(Vec<String>),
}

struct Opcion {
    numero: u32,
    nombre: String,
    tipo: u32,
    unidad: u32,
    tamano: u32,
    capacidades: u32,
    restriccion: Restriccion,
}

impl Opcion {
    fn elegible(&self) -> bool {
        self.capacidades & CAP_ELEGIBLE != 0 && self.capacidades & CAP_INACTIVA == 0
    }
}

/// Las cadenas del protocolo van en ISO 8859-1.
fn latin1(texto: &str) -> Vec<u8> {
    texto.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
}

/// Las veces que se manda el permiso antes de darlo por rechazado.
const INTENTOS_DE_PERMISO: usize = 2;

struct Sesion {
    c: Conexion,
    manejador: u32,
    opciones: Vec<Opcion>,
    clave: Option<Credencial>,
}

impl Sesion {
    fn abrir(red: &Red, uri: &Uri, clave: Option<&Credencial>) -> Result<Sesion, String> {
        let usuario = clave.map(|c| c.usuario.as_str()).filter(|u| !u.is_empty()).unwrap_or("usuario");
        let mut c = Conexion::abrir(red, uri, usuario)?;
        let mut aparato = String::from(uri.ruta.trim_start_matches('/'));
        if aparato.is_empty() {
            aparato = c.aparatos()?.into_iter().next().map(|a| a.0).ok_or_else(|| String::from("el servidor SANE no tiene escáneres"))?;
        }
        c.llamar(Llamada::nueva(ABRIR).cadena(aparato.as_bytes()))?;
        let mut intentos = 0;
        let (estado, manejador) = loop {
            let estado = c.palabra()?;
            let manejador = c.palabra()?;
            let pide = c.cadena()?;
            if pide.is_empty() {
                break (estado, manejador);
            }
            if intentos >= INTENTOS_DE_PERMISO {
                return Err(format!("«{}» rechazó el usuario o la clave", aparato));
            }
            intentos += 1;
            c.autorizar(&pide, clave)?;
        };
        comprobar(estado, "abrir el escáner")?;
        let mut s = Sesion { c, manejador, opciones: Vec::new(), clave: clave.cloned() };
        s.leer_opciones()?;
        Ok(s)
    }

    fn leer_opciones(&mut self) -> Result<(), String> {
        let c = &mut self.c;
        c.llamar(Llamada::nueva(OPCIONES).palabra(self.manejador))?;
        let n = c.cuantos()?;
        self.opciones.clear();
        for numero in 0..n {
            if c.palabra()? != 0 {
                continue;
            }
            let nombre = c.cadena()?;
            c.cadena()?;
            c.cadena()?;
            let tipo = c.palabra()?;
            let unidad = c.palabra()?;
            let tamano = c.palabra()?;
            let capacidades = c.palabra()?;
            let restriccion = match c.palabra()? {
                RESTRICCION_RANGO => {
                    if c.palabra()? != 0 {
                        Restriccion::Ninguna
                    } else {
                        let min = c.palabra()?;
                        let max = c.palabra()?;
                        c.palabra()?;
                        Restriccion::Rango(min, max)
                    }
                }
                RESTRICCION_PALABRAS => {
                    // La primera palabra de la lista es su cuenta.
                    let n = c.cuantos()?;
                    let mut v = Vec::with_capacity(n);
                    for _ in 0..n {
                        v.push(c.palabra()?);
                    }
                    v.drain(..v.len().min(1));
                    Restriccion::Palabras(v)
                }
                RESTRICCION_TEXTOS => {
                    let n = c.cuantos()?;
                    let mut v = Vec::new();
                    for _ in 0..n {
                        let t = c.cadena()?;
                        if !t.is_empty() {
                            v.push(t);
                        }
                    }
                    Restriccion::Textos(v)
                }
                _ => Restriccion::Ninguna,
            };
            self.opciones.push(Opcion { numero: numero as u32, nombre, tipo, unidad, tamano, capacidades, restriccion });
        }
        Ok(())
    }

    fn opcion(&self, nombre: &str) -> Option<&Opcion> {
        self.opciones.iter().find(|o| o.nombre == nombre && o.elegible())
    }

    /// Fija el valor de una opción; si eso cambia las demás, se vuelven a leer.
    fn fijar(&mut self, nombre: &str, palabra: Option<u32>, texto: Option<&str>) -> Result<(), String> {
        let Some(o) = self.opcion(nombre) else { return Ok(()) };
        let mut l = Llamada::nueva(OPCION).palabra(self.manejador).palabra(o.numero).palabra(FIJAR).palabra(o.tipo);
        match (o.tipo, palabra, texto) {
            (TIPO_BOOL | TIPO_ENTERO | TIPO_FIJO, Some(v), _) => {
                l = l.palabra(4).palabra(1).palabra(v);
            }
            (TIPO_TEXTO, _, Some(t)) => {
                // El sitio es el que declara la opción, relleno con ceros.
                let tamano = (o.tamano as usize).min(MAX_CADENA);
                if t.len() >= tamano {
                    return Ok(());
                }
                let mut b = t.as_bytes().to_vec();
                b.resize(tamano, 0);
                l = l.palabra(tamano as u32).palabra(tamano as u32);
                l.0.extend_from_slice(&b);
            }
            _ => return Ok(()),
        }
        let c = &mut self.c;
        c.llamar(l)?;
        let mut intentos = 0;
        let (estado, cambios) = loop {
            let estado = c.palabra()?;
            let cambios = c.palabra()?;
            let tipo = c.palabra()?;
            c.palabra()?;
            let n = c.palabra()? as usize;
            let bytes = match tipo {
                TIPO_BOOL | TIPO_ENTERO | TIPO_FIJO => n.saturating_mul(4),
                TIPO_TEXTO => n,
                _ => 0,
            };
            if bytes > MAX_CADENA * 4 {
                return Err(String::from("el servidor SANE mandó un valor desmesurado"));
            }
            let mut valor = alloc::vec![0; bytes];
            c.exacto(&mut valor)?;
            let pide = c.cadena()?;
            if pide.is_empty() {
                break (estado, cambios);
            }
            if intentos >= INTENTOS_DE_PERMISO {
                return Err(format!("fijar {}: el servidor rechazó el usuario o la clave", nombre));
            }
            intentos += 1;
            c.autorizar(&pide, self.clave.as_ref())?;
        };
        comprobar(estado, &format!("fijar {}", nombre))?;
        // SANE_INFO_RELOAD_OPTIONS.
        if cambios & 2 != 0 {
            self.leer_opciones()?;
        }
        Ok(())
    }

    /// El texto de la lista de `opcion` que contenga alguno de `trozos`.
    fn elegir_texto(&self, opcion: &str, trozos: &[&str]) -> Option<String> {
        let Restriccion::Textos(t) = &self.opcion(opcion)?.restriccion else { return None };
        trozos
            .iter()
            .find_map(|z| t.iter().find(|v| v.to_ascii_lowercase().contains(z)).cloned())
    }

    fn preparar(&mut self, ajustes: &Ajustes) -> Result<(), String> {
        let trozos: &[&str] = match ajustes.fuente {
            Fuente::Plana => &["flatbed", "platen"],
            Fuente::Alimentador => &["adf", "feeder"],
            Fuente::AlimentadorDoble => &["duplex"],
        };
        match self.elegir_texto("source", trozos) {
            Some(v) => self.fijar("source", None, Some(&v))?,
            // Sin lista de fuentes solo hay la superficie plana.
            None if ajustes.fuente != Fuente::Plana => {
                return Err(format!("el escáner no tiene fuente={}", ajustes.fuente.nombre()));
            }
            None => {}
        }
        let trozos: &[&str] = match ajustes.modo {
            Modo::Color => &["color"],
            Modo::Gris => &["gray", "grey"],
            Modo::BlancoNegro => &["lineart", "black", "binary"],
        };
        match self.elegir_texto("mode", trozos) {
            Some(v) => self.fijar("mode", None, Some(&v))?,
            None if self.opcion("mode").is_some() => {
                return Err(format!("el escáner no tiene color={}", ajustes.modo.nombre()));
            }
            None => {}
        }
        if let Some((tipo, ppp)) = self.opcion("resolution").map(|o| {
            let fijo = o.tipo == TIPO_FIJO;
            let entero = |v: u32| if fijo { v >> 16 } else { v };
            let lista: Vec<u32> = match &o.restriccion {
                Restriccion::Palabras(v) => v.iter().map(|&v| entero(v)).collect(),
                _ => Vec::new(),
            };
            let mut ppp = resolucion(ajustes, &lista);
            if let Restriccion::Rango(min, max) = o.restriccion {
                ppp = ppp.max(entero(min)).min(entero(max).max(entero(min)));
            }
            (o.tipo, ppp)
        }) {
            let v = if tipo == TIPO_FIJO { ppp.min(0x7fff) << 16 } else { ppp };
            self.fijar("resolution", Some(v), None)?;
        }
        self.fijar("preview", Some(u32::from(ajustes.vista_previa)), None)?;
        // Toda la superficie: cada esquina en su extremo.
        for (nombre, al_final) in [("tl-x", false), ("tl-y", false), ("br-x", true), ("br-y", true)] {
            let extremo = self.opcion(nombre).and_then(|o| match o.restriccion {
                Restriccion::Rango(min, max) => Some(if al_final { max } else { min }),
                _ => None,
            });
            if let Some(v) = extremo {
                self.fijar(nombre, Some(v), None)?;
            }
        }
        Ok(())
    }

    fn describir(&self) -> String {
        let mut s = String::new();
        for o in self.opciones.iter().filter(|o| o.elegible() && !o.nombre.is_empty()) {
            let unidad = if o.unidad == UNIDAD_MM { " mm" } else { "" };
            let fijo = o.tipo == TIPO_FIJO;
            let numero = |v: u32| if fijo { (v as i32) >> 16 } else { v as i32 };
            match &o.restriccion {
                Restriccion::Textos(t) => s.push_str(&format!("{}: {}\n", o.nombre, t.join(" | "))),
                Restriccion::Rango(a, z) => s.push_str(&format!("{}: {} a {}{}\n", o.nombre, numero(*a), numero(*z), unidad)),
                Restriccion::Palabras(v) => {
                    let v: Vec<String> = v.iter().map(|&v| numero(v).to_string()).collect();
                    s.push_str(&format!("{}: {}{}\n", o.nombre, v.join(","), unidad));
                }
                Restriccion::Ninguna => {}
            }
        }
        s
    }

    fn cancelar(&mut self) {
        if self.c.llamar(Llamada::nueva(CANCELAR).palabra(self.manejador)).is_ok() {
            let _ = self.c.palabra();
        }
    }

    /// Un marco: empieza, trae los datos por su conexión y sus parámetros.
    /// `None`: el alimentador se vació.
    fn marco(&mut self, red: &Red, uri: &Uri, cancelado: &AtomicBool) -> Result<Option<Marco>, String> {
        self.c.llamar(Llamada::nueva(EMPEZAR).palabra(self.manejador))?;
        let mut intentos = 0;
        let (estado, puerto, orden) = loop {
            let estado = self.c.palabra()?;
            let puerto = self.c.palabra()?;
            let orden = self.c.palabra()?;
            let pide = self.c.cadena()?;
            if pide.is_empty() {
                break (estado, puerto, orden);
            }
            if intentos >= INTENTOS_DE_PERMISO {
                return Err(String::from("el servidor SANE rechazó el usuario o la clave"));
            }
            intentos += 1;
            self.c.autorizar(&pide, self.clave.as_ref())?;
        };
        if estado == SIN_DOCUMENTOS {
            return Ok(None);
        }
        comprobar(estado, "empezar a escanear")?;
        let puerto = u16::try_from(puerto).map_err(|_| String::from("puerto de datos inválido"))?;
        let mut datos = Conexion { flujo: TcpFlujo::conectar(red, &uri.equipo, puerto)? };
        datos.flujo.plazo(PLAZO_LARGO);
        self.c.llamar(Llamada::nueva(PARAMETROS).palabra(self.manejador))?;
        let estado = self.c.palabra()?;
        let formato = self.c.palabra()?;
        let ultimo = self.c.palabra()?;
        let por_linea = self.c.palabra()?;
        let pixeles = self.c.palabra()?;
        self.c.palabra()?;
        let bits = self.c.palabra()?;
        comprobar(estado, "pedir los parámetros")?;
        let mut bruto = Documento::default();
        let mut bloque = alloc::vec![0u8; 64 * 1024];
        loop {
            if cancelado.load(Ordering::Acquire) {
                return Err(String::from("cancelado"));
            }
            let mut largo = datos.palabra()?;
            if largo == u32::MAX {
                break;
            }
            while largo > 0 {
                let n = bloque.len().min(largo as usize);
                datos.exacto(&mut bloque[..n])?;
                bruto.agregar(&bloque[..n])?;
                largo -= n as u32;
            }
        }
        Ok(Some(Marco {
            formato,
            ultimo: ultimo != 0,
            por_linea: por_linea as usize,
            pixeles: pixeles as usize,
            bits,
            pequeno: orden == 0x1234,
            datos: bruto,
        }))
    }
}

struct Marco {
    formato: u32,
    ultimo: bool,
    por_linea: usize,
    pixeles: usize,
    bits: u32,
    /// Las muestras de 16 bits vienen con el byte bajo primero.
    pequeno: bool,
    datos: Documento,
}

/// Los marcos de una página hechos imagen PNM: el formato que entienden todos.
fn a_pnm(marcos: &[Marco]) -> Result<Documento, String> {
    let primero = marcos.first().ok_or_else(|| String::from("página sin datos"))?;
    let (pixeles, por_linea, bits) = (primero.pixeles, primero.por_linea, primero.bits);
    let tres = marcos.len() == 3 && marcos.iter().all(|m| (MARCO_ROJO..=MARCO_AZUL).contains(&m.formato));
    if marcos.len() > 1 && !tres {
        return Err(String::from("el escáner mandó marcos de más para una imagen"));
    }
    let canales = if tres || primero.formato == MARCO_RGB { 3 } else { 1 };
    if pixeles == 0 || pixeles > 100_000 || !matches!(bits, 1 | 8 | 16) || (bits == 1 && canales != 1) {
        return Err(format!("imagen que no se sabe armar: {} píxeles, {} bits, {} canales", pixeles, bits, canales));
    }
    let de_marco = if tres { 1 } else { canales };
    let util = if bits == 1 { pixeles.div_ceil(8) } else { pixeles * de_marco * (bits as usize / 8) };
    if por_linea < util || por_linea > util + 4096 {
        return Err(String::from("el servidor SANE declara líneas que no casan con su ancho"));
    }
    // El alto sale de lo que llegó: con el alimentador no se sabe de antemano.
    let alto = marcos.iter().map(|m| m.datos.largo() / por_linea).min().unwrap_or(0);
    if alto == 0 || marcos.iter().any(|m| m.por_linea != por_linea) {
        return Err(String::from("el escáner no mandó una imagen entera"));
    }
    let mut salida = Documento::default();
    let cabecera = match (bits, canales) {
        (1, _) => format!("P4\n{} {}\n", pixeles, alto),
        (b, c) => format!("P{}\n{} {}\n{}\n", if c == 3 { 6 } else { 5 }, pixeles, alto, if b == 8 { 255 } else { 65535 }),
    };
    salida.agregar(cabecera.as_bytes())?;
    let mut fila = alloc::vec![0u8; por_linea];
    let mut junta = alloc::vec![0u8; util * 3];
    let muestra = if bits == 16 { 2 } else { 1 };
    for y in 0..alto {
        for (k, m) in marcos.iter().enumerate() {
            m.datos.copiar(y * por_linea, &mut fila);
            let util_de_fila = &mut fila[..util];
            // PNM lleva las de 16 bits con el byte alto primero.
            if bits == 16 && m.pequeno {
                for par in util_de_fila.chunks_exact_mut(2) {
                    par.swap(0, 1);
                }
            }
            if tres {
                let canal = (m.formato - MARCO_ROJO) as usize;
                for (x, v) in util_de_fila.chunks_exact(muestra).enumerate() {
                    let i = (x * 3 + canal) * muestra;
                    junta[i..i + muestra].copy_from_slice(v);
                }
            } else if k == 0 {
                salida.agregar(util_de_fila)?;
            }
        }
        if tres {
            salida.agregar(&junta)?;
        }
    }
    Ok(salida)
}

/// Las opciones del escáner, en texto.
pub fn describir(red: &Red, uri: &Uri, clave: Option<&Credencial>) -> Result<String, String> {
    let s = Sesion::abrir(red, uri, clave)?;
    Ok(s.describir())
}

pub fn escanear(
    red: &Red,
    uri: &Uri,
    clave: Option<&Credencial>,
    ajustes: &Ajustes,
    cancelado: &AtomicBool,
    entregar: &mut Entregar<'_>,
) -> Result<(), String> {
    let mut s = Sesion::abrir(red, uri, clave)?;
    s.preparar(ajustes)?;
    let mut paginas = 0;
    while paginas < MAX_PAGINAS {
        let mut marcos: Vec<Marco> = Vec::new();
        let vacio = loop {
            match s.marco(red, uri, cancelado) {
                Ok(Some(m)) => {
                    let ultimo = m.ultimo;
                    let valido = m.formato == MARCO_GRIS || m.formato == MARCO_RGB || (MARCO_ROJO..=MARCO_AZUL).contains(&m.formato);
                    if !valido || marcos.len() >= 3 {
                        s.cancelar();
                        return Err(String::from("el escáner manda marcos que no se entienden"));
                    }
                    marcos.push(m);
                    if ultimo {
                        break false;
                    }
                }
                Ok(None) => break true,
                Err(e) => {
                    s.cancelar();
                    return Err(e);
                }
            }
        };
        if vacio {
            break;
        }
        entregar("image/x-portable-anymap", a_pnm(&marcos)?)?;
        paginas += 1;
        if ajustes.fuente == Fuente::Plana {
            break;
        }
    }
    s.cancelar();
    let _ = s.c.llamar(Llamada::nueva(SALIR));
    if paginas == 0 {
        return Err(String::from("el escáner no entregó ninguna página (¿hay papel en el alimentador?)"));
    }
    Ok(())
}
