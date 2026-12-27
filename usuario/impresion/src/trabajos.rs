//! La cola de trabajos y lo que hace cada uno: convertir el documento a algo que la
//! impresora entienda y llevárselo por su camino.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use impresion_formatos::{Codificador, Lenguaje, Opciones, Pagina, texto};
use nv::tiempo::{Duracion, Instante};
use red::cliente::Cliente as Red;

use crate::guardado::TrabajoGuardado;
use crate::documento::{Documento, Salida};
use crate::equipos::{Camino, Impresora, puerta_de_red, puerta_de_usb};
use crate::flujo::{Flujo, PLAZO_LARGO, PLAZO_NORMAL, TcpFlujo};
use crate::ipp::{self, Capacidades, Progreso, Puerta};
use crate::lpd;

/// Trabajos acabados que se recuerdan.
const RECORDADOS: usize = 100;
/// Trabajos a la vez, contando los que esperan.
const MAX_TRABAJOS: usize = 256;
/// Lo que ocupan a la vez todos los documentos en espera.
const MAX_ESPERA: usize = 768 << 20;
const MAX_TEXTO: usize = 16 << 20;
/// Lo que se sigue a un trabajo dentro de la impresora de red.
const SEGUIMIENTO: Duracion = Duracion::desde_s(3600);

/// En qué viene el documento.
#[derive(Clone)]
pub enum Formato {
    /// Se reconoce por el principio del documento al completarlo.
    Auto,
    /// Ya en un formato de la impresora, por su tipo MIME.
    Tipo(String),
    Texto,
    /// Bytes que van tal cual, sin preguntar.
    Crudo,
    /// Páginas como filas de píxeles, una tras otra.
    Pixeles(Pagina),
}

#[derive(Clone, PartialEq, Eq)]
pub enum Situacion {
    Recibiendo,
    EnCola,
    Imprimiendo,
    Terminado,
    Cancelado,
    Fallado(String),
}

impl Situacion {
    pub fn acabado(&self) -> bool {
        matches!(self, Situacion::Terminado | Situacion::Cancelado | Situacion::Fallado(_))
    }

    fn texto(&self) -> String {
        match self {
            Situacion::Recibiendo => String::from("recibiendo"),
            Situacion::EnCola => String::from("en cola"),
            Situacion::Imprimiendo => String::from("imprimiendo"),
            Situacion::Terminado => String::from("terminado"),
            Situacion::Cancelado => String::from("cancelado"),
            Situacion::Fallado(m) => format!("fallado: {}", m),
        }
    }
}

/// El formato de un documento por sus primeros bytes.
fn reconocer(d: &Documento) -> Formato {
    let p = d.principio();
    let tipo = |t: &str| Formato::Tipo(String::from(t));
    if p.starts_with(b"%PDF-") {
        tipo("application/pdf")
    } else if p.starts_with(b"%!") {
        tipo("application/postscript")
    } else if p.starts_with(b"RaS2") {
        tipo("image/pwg-raster")
    } else if p.starts_with(b"UNIRAST") {
        tipo("image/urf")
    } else if p.starts_with(&[0xFF, 0xD8, 0xFF]) {
        tipo("image/jpeg")
    } else if p.starts_with(b"\x89PNG") {
        tipo("image/png")
    } else if p.iter().all(|&b| b >= 0x20 || matches!(b, b'\n' | b'\r' | b'\t' | 0x0C)) {
        Formato::Texto
    } else {
        Formato::Crudo
    }
}

pub struct Trabajo {
    pub id: u32,
    pub impresora: String,
    pub titulo: String,
    pub formato: Formato,
    pub opciones: Opciones,
    pub documento: Documento,
    pub situacion: Situacion,
    /// Lo que pasa ahora («sin papel», «en la impresora»).
    pub mensaje: String,
    pub cancelado: Arc<AtomicBool>,
    /// La conexión que lo está entregando.
    pub de: u64,
    /// Si su documento está en el almacén.
    pub guardado: bool,
}

impl Trabajo {
    pub fn linea(&self) -> String {
        let mut s = format!(
            "trabajo={} impresora={} estado={} título={}",
            self.id,
            self.impresora,
            self.situacion.texto(),
            self.titulo
        );
        if !self.mensaje.is_empty() {
            s.push_str(&format!(" ({})", self.mensaje));
        }
        s
    }
}

#[derive(Default)]
pub struct Cola {
    pub trabajos: Vec<Trabajo>,
    siguiente: u32,
    /// Las impresoras que ya tienen un hilo atendiéndolas.
    pub atendidas: Vec<String>,
}

impl Cola {
    pub fn nuevo(&mut self, impresora: &str, titulo: &str, formato: Formato, opciones: Opciones, de: u64) -> Result<u32, String> {
        // Los acabados más viejos se olvidan.
        while self.trabajos.iter().filter(|t| t.situacion.acabado()).count() > RECORDADOS {
            let Some(i) = self.trabajos.iter().position(|t| t.situacion.acabado()) else { break };
            self.trabajos.remove(i);
        }
        if self.trabajos.len() >= MAX_TRABAJOS {
            return Err(String::from("la cola está llena"));
        }
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        self.trabajos.push(Trabajo {
            id: self.siguiente,
            impresora: impresora.to_string(),
            titulo: titulo.chars().filter(|c| !c.is_control()).take(100).collect(),
            formato,
            opciones,
            documento: Documento::default(),
            situacion: Situacion::Recibiendo,
            mensaje: String::new(),
            cancelado: Arc::new(AtomicBool::new(false)),
            de,
            guardado: false,
        });
        Ok(self.siguiente)
    }

    pub fn siguiente(&self) -> u32 {
        self.siguiente
    }

    /// Los números se siguen dando después de `numero`.
    pub fn seguir_desde(&mut self, numero: u32) {
        self.siguiente = self.siguiente.max(numero);
    }

    /// Devuelve a la cola un trabajo guardado; si su número ya está dado, lleva
    /// otro, que se devuelve.
    pub fn recuperar(&mut self, g: TrabajoGuardado, documento: Documento) -> Result<u32, String> {
        let usado = self.trabajos.iter().any(|t| t.id == g.id);
        let id = self.nuevo(&g.impresora, &g.titulo, g.formato, g.opciones, 0)?;
        let id = if usado { id } else { g.id };
        if let Some(t) = self.trabajos.last_mut() {
            t.id = id;
            t.documento = documento;
            t.situacion = Situacion::EnCola;
        }
        Ok(id)
    }

    pub fn trabajo(&mut self, id: u32) -> Result<&mut Trabajo, String> {
        self.trabajos.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no hay ningún trabajo {}", id))
    }

    /// Más bytes de un documento que la conexión `de` está entregando.
    pub fn datos(&mut self, id: u32, de: u64, datos: &[u8]) -> Result<(), String> {
        let ocupado: usize = self.trabajos.iter().map(|t| t.documento.largo()).sum();
        let t = self.trabajo(id)?;
        if t.situacion != Situacion::Recibiendo || t.de != de {
            return Err(format!("el trabajo {} no está esperando datos de esta conexión", id));
        }
        let hecho = if ocupado.saturating_add(datos.len()) > MAX_ESPERA {
            Err(String::from("los documentos en espera ya ocupan demasiado"))
        } else {
            t.documento.agregar(datos)
        };
        if let Err(e) = &hecho {
            t.situacion = Situacion::Fallado(e.clone());
            t.documento = Documento::default();
        }
        hecho
    }

    pub fn completar(&mut self, id: u32, de: u64) -> Result<String, String> {
        let t = self.trabajo(id)?;
        if t.situacion != Situacion::Recibiendo || t.de != de {
            return Err(format!("el trabajo {} no está esperando datos de esta conexión", id));
        }
        if t.documento.largo() == 0 {
            t.situacion = Situacion::Fallado(String::from("el documento llegó vacío"));
            return Err(String::from("el documento llegó vacío"));
        }
        if matches!(t.formato, Formato::Auto) {
            t.formato = reconocer(&t.documento);
        }
        t.situacion = Situacion::EnCola;
        Ok(t.impresora.clone())
    }

    pub fn cancelar(&mut self, id: u32) -> Result<String, String> {
        let t = self.trabajo(id)?;
        match t.situacion {
            Situacion::Recibiendo | Situacion::EnCola => {
                t.situacion = Situacion::Cancelado;
                t.documento = Documento::default();
                Ok(format!("trabajo {} cancelado", id))
            }
            Situacion::Imprimiendo => {
                t.cancelado.store(true, Ordering::Release);
                Ok(format!("cancelando el trabajo {}", id))
            }
            _ => Err(format!("el trabajo {} ya había acabado", id)),
        }
    }

    /// La conexión `de` se cerró: lo que estaba entregando no llegará entero.
    pub fn abandonar(&mut self, de: u64) {
        for t in &mut self.trabajos {
            if t.de == de && t.situacion == Situacion::Recibiendo {
                t.situacion = Situacion::Fallado(String::from("quien lo mandaba se fue antes de terminar"));
                t.documento = Documento::default();
            }
        }
    }

    /// Los que esperan una impresora que ya no está.
    pub fn huerfanos(&mut self, existe: impl Fn(&str) -> bool) {
        for t in &mut self.trabajos {
            if matches!(t.situacion, Situacion::Recibiendo | Situacion::EnCola) && !existe(&t.impresora) {
                t.situacion = Situacion::Fallado(String::from("la impresora ya no está"));
                t.documento = Documento::default();
            }
        }
    }
}

/// Lo que se toma de la cola para imprimir sin tenerla cerrada.
pub struct Encargo {
    pub titulo: String,
    pub formato: Formato,
    pub opciones: Opciones,
    pub documento: Documento,
    pub cancelado: Arc<AtomicBool>,
}

/// Junta lo que se genera y lo pasa por trozos a la salida.
fn volcar(salida: &mut dyn Salida, buf: &mut Vec<u8>, todo: bool) -> Result<(), String> {
    if todo || buf.len() >= 64 * 1024 {
        salida.poner(buf)?;
        buf.clear();
    }
    Ok(())
}

/// Las páginas de píxeles del documento en `lenguaje`.
fn codificar(e: &Encargo, pagina: Pagina, lenguaje: Lenguaje, opciones: Opciones, salida: &mut dyn Salida) -> Result<(), String> {
    pagina.comprobar().map_err(|x| x.to_string())?;
    let fila_bytes = pagina.bytes_por_fila();
    let por_pagina = fila_bytes.checked_mul(pagina.alto as usize).filter(|&n| n > 0).ok_or_else(|| String::from("página imposible"))?;
    let largo = e.documento.largo();
    if largo % por_pagina != 0 || largo == 0 {
        return Err(format!("{} bytes no son un número entero de páginas de {}", largo, por_pagina));
    }
    let mut c = Codificador::nuevo(lenguaje, opciones);
    let mut fila = alloc::vec![0; fila_bytes];
    let mut buf = Vec::new();
    let mut desde = 0;
    for _ in 0..largo / por_pagina {
        c.empezar_pagina(pagina, &mut buf).map_err(|x| x.to_string())?;
        for _ in 0..pagina.alto {
            if e.cancelado.load(Ordering::Acquire) {
                return Err(String::from("cancelado"));
            }
            e.documento.copiar(desde, &mut fila);
            desde += fila_bytes;
            c.fila(&fila, &mut buf).map_err(|x| x.to_string())?;
            volcar(salida, &mut buf, false)?;
        }
        c.terminar_pagina(&mut buf).map_err(|x| x.to_string())?;
    }
    c.terminar(&mut buf).map_err(|x| x.to_string())?;
    volcar(salida, &mut buf, true)
}

/// Qué se hace con el documento.
#[derive(Clone, Copy)]
enum Conversion {
    Ninguna,
    Texto(Lenguaje),
    Imagen(Pagina, Lenguaje),
}

impl Conversion {
    fn escribir(self, e: &Encargo, opciones: Opciones, salida: &mut dyn Salida) -> Result<(), String> {
        match self {
            Conversion::Ninguna => {
                for t in e.documento.trozos() {
                    if e.cancelado.load(Ordering::Acquire) {
                        return Err(String::from("cancelado"));
                    }
                    salida.poner(t)?;
                }
                Ok(())
            }
            Conversion::Texto(l) => {
                let crudo = e.documento.junto(MAX_TEXTO)?;
                let bytes = texto::documento(l, &String::from_utf8_lossy(&crudo), &opciones).map_err(|x| x.to_string())?;
                salida.poner(&bytes)
            }
            Conversion::Imagen(p, l) => codificar(e, p, l, opciones, salida),
        }
    }

    /// Cuántas veces hay que mandarlo entero porque el formato no lleva copias.
    fn repeticiones(self, copias: u16) -> u16 {
        let sin_copias = match self {
            Conversion::Ninguna => true,
            Conversion::Texto(l) => l == Lenguaje::Pdf,
            Conversion::Imagen(_, l) => matches!(l, Lenguaje::Urf | Lenguaje::Pdf | Lenguaje::EscP),
        };
        if sin_copias { copias.max(1) } else { 1 }
    }
}

/// Los lenguajes en que se sabe escribir texto, por preferencia.
const CON_TEXTO: [Lenguaje; 8] = [
    Lenguaje::Pdf,
    Lenguaje::Ps3,
    Lenguaje::Ps2,
    Lenguaje::Pcl5c,
    Lenguaje::Pcl5e,
    Lenguaje::EscP,
    Lenguaje::EscPos,
    Lenguaje::Zpl,
];

fn lista(ppp: &[u32]) -> String {
    ppp.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(", ")
}

/// Cómo se le manda a una impresora IPP: la conversión, el tipo y las opciones del
/// generador.
fn plan_ipp(i: &Impresora, c: &Capacidades, e: &Encargo) -> Result<(Conversion, String, Opciones), String> {
    let mut o = e.opciones;
    o.color &= c.color;
    match &e.formato {
        // Ya se reconoció al completar el documento.
        Formato::Auto | Formato::Crudo => Ok((Conversion::Ninguna, String::from("application/octet-stream"), o)),
        Formato::Tipo(t) => {
            if c.admite(t) || t == "application/octet-stream" {
                Ok((Conversion::Ninguna, t.clone(), o))
            } else {
                Err(format!("la impresora no admite {}; admite: {}", t, c.formatos.join(" ")))
            }
        }
        Formato::Texto => {
            if c.admite("text/plain") {
                return Ok((Conversion::Ninguna, String::from("text/plain"), o));
            }
            let l = CON_TEXTO
                .into_iter()
                .find(|l| l.mime().is_some_and(|m| c.admite(m)))
                .ok_or_else(|| String::from("esta impresora solo admite imágenes ya compuestas: mande formato=pixeles"))?;
            Ok((Conversion::Texto(l), l.mime().unwrap_or_default().to_string(), o))
        }
        Formato::Pixeles(p) => {
            let sirve = |l: &Lenguaje| {
                l.mime().is_some_and(|m| c.admite(m))
                    && match l {
                        Lenguaje::Pwg => c.ppp_pwg.is_empty() || c.ppp_pwg.contains(&p.ppp),
                        Lenguaje::Urf => c.ppp_urf.is_empty() || c.ppp_urf.contains(&p.ppp),
                        _ => true,
                    }
            };
            let elegido = match i.lenguaje {
                Some(l) => Some(l).filter(sirve),
                None => Lenguaje::TODOS.into_iter().find(sirve),
            };
            let Some(l) = elegido else {
                return Err(if c.ppp_pwg.is_empty() && c.ppp_urf.is_empty() {
                    format!("no se sabe generar ninguno de sus formatos: {}", c.formatos.join(" "))
                } else {
                    format!("la impresora quiere las imágenes a {} ppp", lista(if c.ppp_pwg.is_empty() { &c.ppp_urf } else { &c.ppp_pwg }))
                });
            };
            match l {
                Lenguaje::Pwg => {
                    o.reverso = c.reverso_pwg;
                    if !c.tipos_pwg.is_empty() && !c.tipos_pwg.iter().any(|t| t.starts_with("srgb")) {
                        o.color = false;
                    }
                }
                Lenguaje::Urf => o.reverso = c.reverso_urf,
                _ => {}
            }
            Ok((Conversion::Imagen(*p, l), l.mime().unwrap_or_default().to_string(), o))
        }
    }
}

/// Cómo se le mandan los bytes a una impresora sin IPP.
fn plan_directo(i: &Impresora, e: &Encargo) -> Result<Conversion, String> {
    let suyos: Vec<Lenguaje> = match i.lenguaje {
        Some(l) => alloc::vec![l],
        None => i.lenguajes.clone(),
    };
    let desconocido = || format!("no se sabe qué lenguaje habla «{}»: fíjelo con «ajustar {} lenguaje=…»", i.nombre, i.nombre);
    match &e.formato {
        Formato::Auto | Formato::Crudo => Ok(Conversion::Ninguna),
        Formato::Tipo(t) => {
            if suyos.is_empty() || suyos.iter().any(|l| l.mime().is_some_and(|m| m.eq_ignore_ascii_case(t))) {
                Ok(Conversion::Ninguna)
            } else {
                Err(format!("la impresora no habla {}; para mandarlo igual, formato=crudo", t))
            }
        }
        Formato::Texto => suyos
            .iter()
            .copied()
            .find(|l| CON_TEXTO.contains(l))
            .map(Conversion::Texto)
            .ok_or_else(desconocido),
        Formato::Pixeles(p) => suyos.first().map(|&l| Conversion::Imagen(*p, l)).ok_or_else(desconocido),
    }
}

/// Sigue un trabajo ya aceptado por una impresora IPP hasta que termine.
fn seguir(puerta: &Puerta, c: &Capacidades, numero: i32, cancelado: &AtomicBool, avisar: &mut dyn FnMut(&str)) -> Result<(), String> {
    let limite = Instante::ahora().mas(SEGUIMIENTO);
    let mut fallos = 0;
    loop {
        if cancelado.load(Ordering::Acquire) {
            ipp::cancelar(puerta, c, numero)?;
            return Err(String::from("cancelado"));
        }
        match ipp::progreso(puerta, c, numero) {
            Ok(Progreso::Terminado) => return Ok(()),
            Ok(Progreso::Fallado(m)) => return Err(m),
            Ok(Progreso::EnCurso(m)) => {
                fallos = 0;
                avisar(&m);
            }
            Err(e) => {
                fallos += 1;
                if fallos >= 10 {
                    return Err(format!("la impresora aceptó el trabajo y dejó de contestar: {}", e));
                }
            }
        }
        if limite.vencido() {
            avisar("sigue en la impresora; se deja de vigilar");
            return Ok(());
        }
        nv::hilo::dormir(Duracion::desde_s(2));
    }
}

fn por_ipp(i: &Impresora, puerta: &Puerta, e: &Encargo, avisar: &mut dyn FnMut(&str)) -> Result<(), String> {
    let c = ipp::consultar(puerta)?.capacidades;
    let (conversion, tipo, mut opciones) = plan_ipp(i, &c, e)?;
    let copias = opciones.copias();
    // Si la impresora cuenta las copias se le piden; si no, se manda varias veces.
    let (pedidas, veces) = if u32::from(copias) <= c.copias_maximas { (copias, 1) } else { (1, copias) };
    opciones.copias = 1;
    for _ in 0..veces {
        avisar("enviando");
        let numero = ipp::imprimir(puerta, &c, &e.titulo, &tipo, &opciones, pedidas, &mut |s| conversion.escribir(e, opciones, s))?;
        seguir(puerta, &c, numero, &e.cancelado, avisar)?;
    }
    Ok(())
}

struct ATubo<'a>(&'a mut TcpFlujo);

impl Salida for ATubo<'_> {
    fn poner(&mut self, datos: &[u8]) -> Result<(), String> {
        self.0.escribir(datos)
    }
}

/// Imprime un encargo en su impresora. `avisar` recibe lo que va pasando.
pub fn imprimir(i: &Impresora, red: Option<Arc<Red>>, e: &Encargo, avisar: &mut dyn FnMut(&str)) -> Result<(), String> {
    let sin_red = || String::from("el servicio no tiene conexión con la red");
    match &i.camino {
        Camino::Ipp(uri) => por_ipp(i, &puerta_de_red(red, uri, i.huella, i.clave.clone()), e, avisar),
        Camino::Usb { http, .. } if !http.is_empty() => por_ipp(i, &puerta_de_usb(http, "/ipp/print", i.clave.clone()), e, avisar),
        Camino::Usb { crudo, .. } => {
            let enlace = crudo.as_ref().ok_or_else(|| String::from("la impresora se desconectó"))?;
            let conversion = plan_directo(i, e)?;
            let veces = conversion.repeticiones(e.opciones.copias());
            let mut opciones = e.opciones;
            if veces > 1 {
                opciones.copias = 1;
            }
            struct AUsb<'a> {
                enlace: &'a crate::local::Enlace,
                cancelado: &'a AtomicBool,
                avisar: &'a mut dyn FnMut(&str),
            }
            impl Salida for AUsb<'_> {
                fn poner(&mut self, datos: &[u8]) -> Result<(), String> {
                    self.enlace.mandar(datos, self.cancelado, self.avisar)
                }
            }
            for _ in 0..veces {
                avisar("enviando");
                let mut salida = AUsb { enlace, cancelado: &e.cancelado, avisar: &mut *avisar };
                conversion.escribir(e, opciones, &mut salida)?;
                enlace.vaciar(&e.cancelado, avisar)?;
            }
            Ok(())
        }
        Camino::Tubo(uri) => {
            let red = red.ok_or_else(sin_red)?;
            let conversion = plan_directo(i, e)?;
            let veces = conversion.repeticiones(e.opciones.copias());
            let mut opciones = e.opciones;
            if veces > 1 {
                opciones.copias = 1;
            }
            let mut flujo = TcpFlujo::conectar(&red, &uri.equipo, uri.puerto)?;
            flujo.plazo(PLAZO_LARGO);
            avisar("enviando");
            for _ in 0..veces {
                conversion.escribir(e, opciones, &mut ATubo(&mut flujo))?;
            }
            flujo.terminar_envio()?;
            // Algunas devuelven estado antes de cerrar; si no cierran, no importa.
            flujo.plazo(PLAZO_NORMAL);
            let mut basura = [0u8; 1024];
            for _ in 0..64 {
                if !matches!(flujo.leer(&mut basura), Ok(n) if n > 0) {
                    break;
                }
            }
            Ok(())
        }
        Camino::Lpd(uri) => {
            let red = red.ok_or_else(sin_red)?;
            let conversion = plan_directo(i, e)?;
            let copias = e.opciones.copias();
            // LPD cuenta las copias en su archivo de control.
            let veces = conversion.repeticiones(copias);
            let mut opciones = e.opciones;
            if veces > 1 {
                opciones.copias = 1;
            }
            let mut convertido = Documento::default();
            conversion.escribir(e, opciones, &mut convertido)?;
            avisar("enviando");
            lpd::imprimir(&red, uri, &e.titulo, &convertido, veces, &e.cancelado)
        }
    }
}
