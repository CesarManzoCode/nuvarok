//! El servidor de avisos del bus de la sesión (`org.freedesktop.Notifications`):
//! la personalidad se conecta al bus como un programa más, toma el nombre sin
//! quitárselo a nadie y pasa cada aviso al escritorio. Un hilo por bus, que
//! duerme hasta que llega algo.

mod codec;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ventanas::{DetalleDeAviso, Escritorio};
use nv::eprintln;
use nv::interfaz::senales;
use nv::sinc::Mutex;
use nv::tiempo::Duracion;
use nv::{Canal, Error};

use codec::{Cabecera, Escritor, Lector, Mensaje};

use crate::contexto::contexto;
use crate::espera::{Avisable, ev};
use crate::hilo::Timbre;
use crate::mundo::Mundo;
use crate::reactor::{self, Observador};
use crate::red::{ConexionInterna, Escucha};

const NOMBRE: &str = "org.freedesktop.Notifications";
const OBJETO: &str = "/org/freedesktop/Notifications";
const BUS: &str = "org.freedesktop.DBus";
/// Avisos de los que se recuerdan las acciones, como en el escritorio.
const VIVOS: usize = 64;
/// Lo que espera por salir: con más, no se lee; con el doble de tope, se deja.
const PENDIENTE: usize = 64 * 1024;
const PENDIENTE_TOPE: usize = 1024 * 1024;
/// `NameOwnerChanged` y demás no interesan; estas son las series propias.
const SERIE_HELLO: u32 = 1;
const SERIE_NOMBRE: u32 = 2;

const INTROSPECCION: &str = r#"<node>
 <interface name="org.freedesktop.Notifications">
  <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
  <method name="GetCapabilities"><arg type="as" direction="out"/></method>
  <method name="GetServerInformation"><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/></method>
  <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
 </interface>
 <interface name="org.freedesktop.DBus.Peer"><method name="Ping"/></interface>
 <interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg type="s" direction="out"/></method></interface>
</node>"#;

/// La conexión con el escritorio de cada distribución, la de su pantalla.
static ESCRITORIOS: Mutex<Vec<(String, Arc<Escritorio>)>> = Mutex::new(Vec::new());

/// Por dónde se avisa en `mundo`. La llama `pantalla` cuando prepara la suya.
pub fn escritorio(mundo: &str, canal: Canal) {
    let mut e = Escritorio::nuevo(canal);
    e.0.espera = Duracion::desde_s(5);
    let mut v = ESCRITORIOS.tomar();
    v.retain(|x| x.0 != mundo);
    v.push((String::from(mundo), Arc::new(e)));
}

struct Campana(Arc<Timbre>);

impl Observador for Campana {
    fn paso(&self, _senales: u32) {
        self.0.tocar();
    }
}

/// Se conecta al bus que `escucha` y lo atiende hasta que se cierre.
pub fn conectar(escucha: &Escucha, mundo: &Mundo) {
    let conexion = match escucha.conectar() {
        Ok(c) => c,
        Err(e) => return eprintln!("linux: avisos: no se pudo conectar al bus: {}", e.nombre()),
    };
    let (nombre, raiz) = (mundo.nombre.clone(), mundo.raiz.clone());
    let hilo = nv::hilo::crear(
        "avisos",
        128 * 1024,
        Box::new(move || {
            atender(conexion, nombre, raiz);
            0
        }),
    );
    match hilo {
        Ok(h) => h.desprender(),
        Err(e) => eprintln!("linux: avisos: no se pudo crear el hilo: {}", e.nombre()),
    }
}

struct Servidor {
    mundo: String,
    raiz: String,
    serie: u32,
    salida: Vec<u8>,
    /// Número del aviso, los identificadores de sus acciones y si sigue a la
    /// vista. Cerrado se conserva: del historial se puede elegir todavía.
    vivos: Vec<(u32, Vec<String>, bool)>,
    /// Por aquí dice el escritorio la acción elegida y lo que se cerró; el
    /// primero es el propio.
    acciones: Option<(Canal, Canal)>,
}

fn atender(conexion: ConexionInterna, mundo: String, raiz: String) {
    let timbre = Arc::new(Timbre::nuevo());
    let fuerte: Arc<dyn Avisable> = timbre.clone();
    let _inscripcion = conexion.cola().inscribir(ev::LECTURA | ev::ESCRITURA, Arc::downgrade(&fuerte) as Weak<dyn Avisable>);
    let campana: Arc<dyn Observador> = Arc::new(Campana(timbre.clone()));
    let acciones = Canal::crear().ok();
    let _observacion = acciones
        .as_ref()
        .and_then(|(c, _)| reactor::observar(c.manija(), senales::LEGIBLE, &campana).ok());
    let mut s = Servidor { mundo, raiz, serie: SERIE_NOMBRE, salida: Vec::new(), vivos: Vec::new(), acciones };
    s.saludar();
    let mut entrada: Vec<u8> = Vec::new();
    let mut saludado = false;
    // De un mensaje demasiado largo, lo que falta por tirar.
    let mut tirar = 0;
    let mut trozo = alloc::vec![0u8; 16 * 1024];
    loop {
        // Se limpia antes de mirar: lo que llegue después vuelve a tocarlo.
        timbre.limpiar();
        s.elegidas();
        loop {
            if !s.salida.is_empty() {
                match conexion.escribir(&s.salida, Vec::new()) {
                    Ok(n) => drop(s.salida.drain(..n)),
                    Err(crate::errno::Errno::EAGAIN) => {}
                    Err(_) => return,
                }
            }
            if s.salida.len() > PENDIENTE_TOPE {
                return eprintln!("linux: avisos: el bus no recibe, se deja de atender");
            }
            if s.salida.len() > PENDIENTE {
                break;
            }
            let leidos = match conexion.leer(&mut trozo) {
                Ok((0, _)) => return,
                Ok((n, _)) => n,
                Err(crate::errno::Errno::EAGAIN) => break,
                Err(_) => return,
            };
            let nuevo = &trozo[..leidos];
            let salto = tirar.min(nuevo.len());
            tirar -= salto;
            entrada.extend_from_slice(&nuevo[salto..]);
            if !saludado {
                // La línea `OK …` de la autenticación va antes de los mensajes.
                let Some(fin) = entrada.windows(2).position(|x| x == b"\r\n") else {
                    if entrada.len() > 1024 {
                        return eprintln!("linux: avisos: el bus no contestó la autenticación");
                    }
                    continue;
                };
                if !entrada.starts_with(b"OK ") {
                    return eprintln!("linux: avisos: el bus no aceptó la autenticación");
                }
                entrada.drain(..fin + 2);
                saludado = true;
            }
            let mut hechos = 0;
            loop {
                let resto = &entrada[hechos..];
                let (antes, cuerpo) = match codec::medidas(resto) {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(()) => return eprintln!("linux: avisos: llegó del bus algo que no es un mensaje"),
                };
                if resto.len() < antes {
                    break;
                }
                let total = antes + cuerpo;
                if total <= codec::MAXIMO && resto.len() < total {
                    break;
                }
                let Some(c) = codec::cabecera(resto) else {
                    return eprintln!("linux: avisos: llegó del bus una cabecera que no se entiende");
                };
                if total > codec::MAXIMO {
                    s.fallo(&c, "org.freedesktop.DBus.Error.LimitsExceeded", "el mensaje es demasiado largo");
                    let hay = resto.len().min(total);
                    (tirar, hechos) = (total - hay, hechos + hay);
                    continue;
                }
                s.llego(&c, &resto[c.cuerpo..c.total]);
                hechos += total;
            }
            entrada.drain(..hechos);
            if entrada.is_empty() && entrada.capacity() > PENDIENTE {
                entrada = Vec::new();
            }
        }
        timbre.dormir(None);
    }
}

/// La ruta de un `file://`, con sus `%xx` deshechos.
fn de_archivo(t: &str) -> String {
    let Some(ruta) = t.strip_prefix("file://") else { return t.to_string() };
    let mut v = Vec::new();
    let mut b = ruta.bytes();
    let hex = |c: Option<u8>| c.and_then(|c| char::from(c).to_digit(16));
    while let Some(c) = b.next() {
        if c == b'%'
            && let (Some(x), Some(y)) = (hex(b.next()), hex(b.next()))
        {
            v.push((x * 16 + y) as u8);
        } else {
            v.push(c);
        }
    }
    String::from_utf8_lossy(&v).into_owned()
}

fn corto(t: &str, n: usize) -> &str {
    t.char_indices().nth(n).map_or(t, |(i, _)| &t[..i])
}

impl Servidor {
    /// Autenticación, `Hello` y el nombre, todo de una vez.
    fn saludar(&mut self) {
        let uid: String = contexto().persona.uid.to_string().bytes().map(|b| format!("{:02x}", b)).collect();
        self.salida = format!("\0AUTH EXTERNAL {}\r\nBEGIN\r\n", uid).into_bytes();
        let llamada = |miembro, firma| Mensaje {
            tipo: codec::LLAMADA,
            ruta: "/org/freedesktop/DBus",
            interfaz: BUS,
            destino: BUS,
            miembro,
            firma,
            ..Mensaje::default()
        };
        self.salida.extend(llamada("Hello", "").bytes(SERIE_HELLO, &[]));
        let mut e = Escritor::default();
        // 1 = otro puede reemplazarnos. Con dueño, se queda en la cola.
        e.texto(NOMBRE).u32(1);
        self.salida.extend(llamada("RequestName", "su").bytes(SERIE_NOMBRE, &e.0));
    }

    fn mandar(&mut self, m: Mensaje<'_>, cuerpo: &[u8]) {
        self.serie = self.serie.wrapping_add(1).max(SERIE_NOMBRE + 1);
        let bytes = m.bytes(self.serie, cuerpo);
        self.salida.extend(bytes);
    }

    fn responder(&mut self, c: &Cabecera, firma: &str, cuerpo: &[u8]) {
        if c.banderas & codec::SIN_RESPUESTA == 0 {
            self.mandar(Mensaje { tipo: codec::RESPUESTA, responde_a: c.serie, destino: &c.remitente, firma, ..Mensaje::default() }, cuerpo);
        }
    }

    fn fallo(&mut self, c: &Cabecera, error: &str, texto: &str) {
        if c.tipo == codec::LLAMADA && c.banderas & codec::SIN_RESPUESTA == 0 {
            let mut e = Escritor::default();
            e.texto(texto);
            let m = Mensaje { tipo: codec::ERROR, responde_a: c.serie, destino: &c.remitente, error, firma: "s", ..Mensaje::default() };
            self.mandar(m, &e.0);
        }
    }

    fn senal(&mut self, miembro: &str, firma: &str, cuerpo: &[u8]) {
        let m = Mensaje { tipo: codec::SENAL, ruta: OBJETO, interfaz: NOMBRE, miembro, firma, ..Mensaje::default() };
        self.mandar(m, cuerpo);
    }

    /// Dice que se cerró, una sola vez. Las razones del escritorio
    /// (`cierre_de_aviso`) llevan los números de la norma.
    fn cerrado(&mut self, numero: u32, razon: u32) {
        if let Some(v) = self.vivos.iter_mut().find(|x| x.0 == numero && x.2) {
            v.2 = false;
            let mut e = Escritor::default();
            e.u32(numero).u32(razon);
            self.senal("NotificationClosed", "uu", &e.0);
        }
    }

    /// Lo que el escritorio diga que se eligió o se cerró.
    fn elegidas(&mut self) {
        while let Some(m) = self.acciones.as_ref().and_then(|(c, _)| c.leer().ok()) {
            let mut l = entorno::codec::Lector(&m.datos);
            let (Ok(numero), Ok(cual), Ok(razon)) = (l.u32(), l.texto(), l.u32()) else { continue };
            if razon != 0 {
                self.cerrado(numero, razon);
                continue;
            }
            let Some(clave) = self
                .vivos
                .iter()
                .find(|x| x.0 == numero)
                .and_then(|x| x.1.get(cual.parse::<usize>().ok()?))
                .cloned()
            else {
                continue;
            };
            let mut e = Escritor::default();
            e.u32(numero).texto(&clave);
            self.senal("ActionInvoked", "us", &e.0);
        }
    }

    fn llego(&mut self, c: &Cabecera, cuerpo: &[u8]) {
        match c.tipo {
            codec::LLAMADA => self.llamada(c, cuerpo),
            codec::ERROR if c.remitente == BUS && (c.responde_a == SERIE_HELLO || c.responde_a == SERIE_NOMBRE) => {
                eprintln!("linux: avisos: el bus no dio el nombre: {}", c.error);
            }
            // `NameAcquired` y `NameLost` no piden nada: el bus solo manda las
            // llamadas a quien tiene el nombre.
            _ => {}
        }
    }

    fn llamada(&mut self, c: &Cabecera, cuerpo: &[u8]) {
        let en = |i: &str| c.interfaz.is_empty() || c.interfaz == i;
        let mut e = Escritor::default();
        match c.miembro.as_str() {
            "Ping" if en("org.freedesktop.DBus.Peer") => self.responder(c, "", &[]),
            "Introspect" if en("org.freedesktop.DBus.Introspectable") => {
                let hijo = match c.ruta.as_str() {
                    "/" => Some("org"),
                    "/org" => Some("freedesktop"),
                    "/org/freedesktop" => Some("Notifications"),
                    OBJETO => None,
                    _ => return self.fallo(c, "org.freedesktop.DBus.Error.UnknownObject", "no hay tal objeto"),
                };
                match hijo {
                    Some(h) => e.texto(&format!("<node><node name=\"{}\"/></node>", h)),
                    None => e.texto(INTROSPECCION),
                };
                self.responder(c, "s", &e.0);
            }
            _ if c.ruta != OBJETO => self.fallo(c, "org.freedesktop.DBus.Error.UnknownObject", "no hay tal objeto"),
            "GetCapabilities" if en(NOMBRE) => {
                e.textos(&["actions", "body"]);
                self.responder(c, "as", &e.0);
            }
            "GetServerInformation" if en(NOMBRE) => {
                e.texto("Nuvarok").texto("Nuvarok").texto("1").texto("1.2");
                self.responder(c, "ssss", &e.0);
            }
            "CloseNotification" if en(NOMBRE) => {
                let mut l = Lector::nuevo(cuerpo, c.grande);
                let Some(numero) = l.u32().filter(|_| c.firma == "u") else {
                    return self.fallo(c, "org.freedesktop.DBus.Error.InvalidArgs", "se esperaba el número");
                };
                // El escritorio avisa del cierre por el canal, y de ahí sale la señal.
                let abierto = self.vivos.iter().any(|x| x.0 == numero && x.2);
                match self.mio().filter(|_| abierto).map_or(Ok(()), |e| e.quitar_aviso(numero)) {
                    Ok(()) => self.responder(c, "", &[]),
                    Err(f) => self.fallo(c, "org.freedesktop.DBus.Error.Failed", &format!("el escritorio no quitó el aviso: {}", f)),
                }
            }
            "Notify" if en(NOMBRE) => {
                let Some(a) = codec::aviso(cuerpo, c.grande).filter(|_| c.firma == "susssasa{sv}i") else {
                    return self.fallo(c, "org.freedesktop.DBus.Error.InvalidArgs", "no es un aviso");
                };
                match self.avisar(&a) {
                    Ok(numero) => {
                        e.u32(numero);
                        self.responder(c, "u", &e.0);
                    }
                    Err(texto) => self.fallo(c, "org.freedesktop.DBus.Error.Failed", &texto),
                }
            }
            _ => self.fallo(c, "org.freedesktop.DBus.Error.UnknownMethod", "no hay tal método"),
        }
    }

    /// Una ruta como la ve el escritorio, o el nombre de un icono.
    fn icono(&self, t: &str) -> Option<String> {
        let t = de_archivo(t);
        if t.starts_with('/') {
            return crate::aplicaciones::a_nuvarok(&self.raiz, &t);
        }
        (!t.is_empty()).then_some(t)
    }

    fn mio(&self) -> Option<Arc<Escritorio>> {
        ESCRITORIOS.tomar().iter().find(|x| x.0 == self.mundo).map(|x| x.1.clone())
    }

    fn avisar(&mut self, a: &codec::Aviso<'_>) -> Result<u32, String> {
        let Some(escritorio) = self.mio() else { return Err(String::from("no hay escritorio donde avisar")) };
        let titulo = codec::sin_marcado(a.titulo, 200);
        let texto = codec::sin_marcado(a.cuerpo, 2000);
        let icono = [a.imagen, a.icono, a.escritorio].iter().find_map(|t| self.icono(t)).unwrap_or_default();
        // Al escritorio va el lugar de cada una: la suya puede llevar `=`.
        let acciones: Vec<String> = a
            .acciones
            .iter()
            .enumerate()
            .map(|(i, (_, r))| format!("{}={}", i, if r.is_empty() { "Abrir" } else { corto(r, 64) }))
            .collect();
        let acciones: Vec<&str> = acciones.iter().map(String::as_str).collect();
        let d = DetalleDeAviso {
            titulo: &titulo,
            cuerpo: &texto,
            aplicacion: corto(a.aplicacion, 256),
            urgencia: a.urgencia.map_or(1, u32::from).min(2),
            categoria: corto(a.categoria, 256),
            icono: corto(&icono, 1024),
            progreso: a.valor.and_then(|v| u32::try_from(v).ok()),
            etiqueta: corto(a.etiqueta, 256),
            duracion_ms: u32::try_from(a.duracion).ok(),
            acciones: &acciones,
            reemplaza: a.reemplaza,
        };
        let respuesta = self.acciones.as_ref().map(|x| &x.1);
        let numero = escritorio.avisar_con(&d, respuesta).map_err(|f| {
            if f.error == Error::ParCerrado {
                ESCRITORIOS.tomar().retain(|x| !Arc::ptr_eq(&x.1, &escritorio));
            }
            format!("el escritorio no puso el aviso: {}", f)
        })?;
        self.vivos.retain(|x| x.0 != numero);
        if self.vivos.len() >= VIVOS {
            self.vivos.remove(0);
        }
        self.vivos.push((numero, a.acciones.iter().map(|x| String::from(corto(x.0, 256))).collect(), true));
        Ok(numero)
    }
}
