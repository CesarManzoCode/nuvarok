//! HTTP/1.1 sobre `red` (TLS lo pone `fuentes`): redirecciones, trozos,
//! reanudación, varios espejos y límites. Nada de lo que llega por aquí se cree
//! sin su firma o el resumen que una firma cubre.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use archivos::Cliente as Archivos;
use biblioteca as nv;
use cripto::{Resumen, sha256::Sha256};
use nv::tiempo::{Duracion, plazo_en};
use red::cliente::{Cliente as Red, ConexionTcp, ErrorRed};
use red::dns::Resolutor;

use crate::avance::{CANCELADO, Progreso};
use crate::catalogo::RAICES;
use crate::fuentes::{Flujo, R, Transporte, tls};

const PLAZO_CONECTAR: Duracion = Duracion::desde_s(30);
/// Segundos sin recibir nada con los que una conexión se da por cortada.
const SILENCIO_S: u32 = 60;
const MAX_CABECERAS: usize = 64 * 1024;
const MAX_REDIRECCIONES: u32 = 8;
/// Vueltas a la lista de espejos sin avanzar antes de rendirse.
const VUELTAS: u32 = 3;

pub fn ahora() -> u64 {
    (nv::tiempo::pared() / 1_000_000_000).max(0) as u64
}

pub fn hexa(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

struct Tcp {
    conexion: ConexionTcp,
    cancelar: Arc<AtomicBool>,
}

impl Flujo for Tcp {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        // De a un segundo, para atender la cancelación.
        for _ in 0..SILENCIO_S {
            if self.cancelar.load(Ordering::Relaxed) {
                return Err(String::from(CANCELADO));
            }
            match self.conexion.recibir(destino, plazo_en(Duracion::desde_s(1))) {
                Ok(n) => return Ok(n),
                Err(ErrorRed::Sistema(nv::Error::PlazoVencido | nv::Error::Interrumpido)) => {}
                Err(e) => return Err(format!("la conexión se cortó: {}", e)),
            }
        }
        Err(format!("el servidor lleva {} s sin mandar nada", SILENCIO_S))
    }
}

impl Transporte for Tcp {
    fn escribir_todo(&mut self, datos: &[u8]) -> R<()> {
        self.conexion.enviar_todo(datos, plazo_en(PLAZO_CONECTAR)).map_err(|e| format!("no se pudo enviar: {}", e))
    }
}

struct Url {
    cifrada: bool,
    servidor: String,
    puerto: u16,
    ruta: String,
}

impl Url {
    fn leer(texto: &str) -> R<Url> {
        let mala = || format!("dirección que no se entiende: {}", texto);
        let (cifrada, resto) = match (texto.strip_prefix("https://"), texto.strip_prefix("http://")) {
            (Some(r), _) => (true, r),
            (_, Some(r)) => (false, r),
            _ => return Err(mala()),
        };
        // Nada de espacios ni saltos: irían dentro de la petición.
        if resto.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err(mala());
        }
        let corte = resto.find(['/', '?']).unwrap_or(resto.len());
        let (lugar, ruta) = resto.split_at(corte);
        let (servidor, puerto) = match lugar.rsplit_once(':') {
            Some((s, p)) => (s, p.parse().map_err(|_| mala())?),
            None => (lugar, if cifrada { 443 } else { 80 }),
        };
        if servidor.is_empty() || servidor.contains('@') {
            return Err(mala());
        }
        let ruta = if ruta.starts_with('/') { String::from(ruta) } else { format!("/{}", ruta) };
        Ok(Url { cifrada, servidor: String::from(servidor), puerto, ruta })
    }

    fn texto(&self) -> String {
        format!("{}://{}:{}{}", if self.cifrada { "https" } else { "http" }, self.servidor, self.puerto, self.ruta)
    }

    /// El destino de un `Location` recibido al pedir `self`.
    fn unir(&self, destino: &str) -> R<Url> {
        if destino.starts_with("https://") || destino.starts_with("http://") {
            return Url::leer(destino);
        }
        let base = self.texto();
        let raiz = base.len() - self.ruta.len();
        if let Some(resto) = destino.strip_prefix("//") {
            return Url::leer(&format!("{}://{}", if self.cifrada { "https" } else { "http" }, resto));
        }
        if destino.starts_with('/') {
            return Url::leer(&format!("{}{}", &base[..raiz], destino));
        }
        let sin_consulta = self.ruta.split('?').next().unwrap_or("/");
        let carpeta = sin_consulta.rfind('/').map_or("/", |k| &sin_consulta[..=k]);
        Url::leer(&format!("{}{}{}", &base[..raiz], carpeta, destino))
    }
}

/// Lee una conexión con un búfer, para partir cabeceras y trozos.
struct Entrada {
    de: Box<dyn Transporte>,
    buf: Vec<u8>,
    desde: usize,
    hasta: usize,
}

impl Entrada {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        if self.desde == self.hasta {
            self.desde = 0;
            self.hasta = self.de.leer(&mut self.buf)?.min(self.buf.len());
        }
        let n = destino.len().min(self.hasta - self.desde);
        destino[..n].copy_from_slice(&self.buf[self.desde..self.desde + n]);
        self.desde += n;
        Ok(n)
    }

    fn renglon(&mut self) -> R<String> {
        let mut r = Vec::new();
        let mut b = [0u8];
        loop {
            if self.leer(&mut b)? == 0 {
                return Err(String::from("el servidor cortó a media respuesta"));
            }
            if b[0] == b'\n' {
                break;
            }
            r.push(b[0]);
            if r.len() > MAX_CABECERAS {
                return Err(String::from("el servidor manda cabeceras sin fin"));
            }
        }
        if r.last() == Some(&b'\r') {
            r.pop();
        }
        Ok(String::from_utf8_lossy(&r).into_owned())
    }
}

enum Largo {
    /// Bytes que faltan.
    Fijo(u64),
    /// Bytes que faltan del trozo, y si ya hubo alguno.
    Trozos(u64, bool),
    /// Hasta que el servidor cierre.
    HastaCerrar,
    Fin,
}

/// El cuerpo de una respuesta.
pub struct Cuerpo {
    de: Entrada,
    largo: Largo,
}

impl Flujo for Cuerpo {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        let cortado = || String::from("la descarga llegó cortada");
        loop {
            match self.largo {
                Largo::Fin | Largo::Fijo(0) => return Ok(0),
                Largo::HastaCerrar => return self.de.leer(destino),
                Largo::Fijo(faltan) | Largo::Trozos(faltan @ 1.., _) => {
                    let tope = destino.len().min(usize::try_from(faltan).unwrap_or(usize::MAX));
                    let n = self.de.leer(&mut destino[..tope])?;
                    if n == 0 && tope > 0 {
                        return Err(cortado());
                    }
                    match &mut self.largo {
                        Largo::Fijo(f) | Largo::Trozos(f, _) => *f -= n as u64,
                        _ => {}
                    }
                    return Ok(n);
                }
                Largo::Trozos(0, hubo) => {
                    if hubo && !self.de.renglon()?.is_empty() {
                        return Err(cortado());
                    }
                    let renglon = self.de.renglon()?;
                    let numero = renglon.split(';').next().unwrap_or("").trim();
                    let n = u64::from_str_radix(numero, 16).map_err(|_| cortado())?;
                    if n == 0 {
                        while !self.de.renglon()?.is_empty() {}
                        self.largo = Largo::Fin;
                    } else {
                        self.largo = Largo::Trozos(n, true);
                    }
                }
            }
        }
    }
}

struct Respuesta {
    estado: u32,
    cuerpo: Cuerpo,
    /// Desde qué byte manda, si contestó a un rango.
    desde: u64,
}

/// Por qué no se pudo bajar algo.
pub enum Falta {
    /// Ningún espejo lo tiene.
    NoEsta,
    Fallo(String),
}

impl From<String> for Falta {
    fn from(t: String) -> Falta {
        Falta::Fallo(t)
    }
}

impl Falta {
    pub fn texto(self, que: &str) -> String {
        match self {
            Falta::NoEsta => format!("ningún espejo tiene {}", que),
            Falta::Fallo(t) => format!("no se pudo bajar {}: {}", que, t),
        }
    }
}

pub struct Web {
    red: Red,
    resolutor: Resolutor,
    cancelar: Arc<AtomicBool>,
}

impl Web {
    pub fn nueva(red: Red, cancelar: Arc<AtomicBool>) -> Web {
        Web { red, resolutor: Resolutor::nuevo(), cancelar }
    }

    fn conectar(&mut self, url: &Url) -> R<Box<dyn Transporte>> {
        let conexion = self
            .resolutor
            .conectar_tcp(&self.red, &url.servidor, url.puerto, 0, PLAZO_CONECTAR)
            .map_err(|e| format!("no se pudo conectar con {}: {} (¿hay red?)", url.servidor, e))?;
        let tcp = Box::new(Tcp { conexion, cancelar: self.cancelar.clone() });
        if url.cifrada {
            tls(tcp, &url.servidor, RAICES, ahora()).map_err(|e| format!("TLS con {}: {}", url.servidor, e))
        } else {
            Ok(tcp)
        }
    }

    /// Un `GET` desde el byte `desde`, siguiendo redirecciones.
    fn pedir(&mut self, direccion: &str, desde: u64) -> R<Respuesta> {
        let mut url = Url::leer(direccion)?;
        for _ in 0..=MAX_REDIRECCIONES {
            let mut de = self.conectar(&url)?;
            let puerto = if url.puerto == if url.cifrada { 443 } else { 80 } { String::new() } else { format!(":{}", url.puerto) };
            let mut peticion = format!(
                "GET {} HTTP/1.1\r\nHost: {}{}\r\nUser-Agent: nuvarok-distribuciones\r\nAccept: */*\r\nConnection: close\r\n",
                url.ruta, url.servidor, puerto
            );
            if desde > 0 {
                peticion.push_str(&format!("Range: bytes={}-\r\n", desde));
            }
            peticion.push_str("\r\n");
            de.escribir_todo(peticion.as_bytes())?;
            let mut de = Entrada { de, buf: vec![0; 64 * 1024], desde: 0, hasta: 0 };

            let linea = de.renglon()?;
            let estado: u32 = linea
                .strip_prefix("HTTP/1.")
                .and_then(|r| r.split(' ').nth(1))
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| format!("{} no contesta en HTTP", url.servidor))?;
            let (mut largo, mut destino, mut rango, mut leidos) = (Largo::HastaCerrar, None, 0, 0);
            loop {
                let r = de.renglon()?;
                if r.is_empty() {
                    break;
                }
                leidos += r.len();
                if leidos > MAX_CABECERAS {
                    return Err(String::from("el servidor manda cabeceras sin fin"));
                }
                let Some((nombre, valor)) = r.split_once(':') else { continue };
                let valor = valor.trim();
                if nombre.eq_ignore_ascii_case("content-length") && !matches!(largo, Largo::Trozos(..)) {
                    largo = Largo::Fijo(valor.parse().map_err(|_| "largo de respuesta que no es un número")?);
                } else if nombre.eq_ignore_ascii_case("transfer-encoding") && valor.to_ascii_lowercase().ends_with("chunked") {
                    largo = Largo::Trozos(0, false);
                } else if nombre.eq_ignore_ascii_case("location") {
                    destino = Some(String::from(valor));
                } else if nombre.eq_ignore_ascii_case("content-range") {
                    rango = valor.strip_prefix("bytes ").and_then(|v| v.split('-').next()).and_then(|v| v.parse().ok()).unwrap_or(0);
                }
            }
            match (estado, destino) {
                (301 | 302 | 303 | 307 | 308, Some(d)) => url = url.unir(&d)?,
                _ => {
                    let desde = if estado == 206 { rango } else { 0 };
                    return Ok(Respuesta { estado, cuerpo: Cuerpo { de, largo }, desde });
                }
            }
        }
        Err(format!("demasiadas redirecciones desde {}", direccion))
    }

    /// Algo pequeño, entero en memoria, del primer espejo que lo dé.
    pub fn traer(&mut self, espejos: &[&str], ruta: &str, maximo: usize) -> Result<Vec<u8>, Falta> {
        let mut ultimo = Falta::NoEsta;
        for espejo in espejos {
            if self.cancelar.load(Ordering::Relaxed) {
                return Err(Falta::Fallo(String::from(CANCELADO)));
            }
            match self.traer_de(&format!("{}{}", espejo, ruta), maximo) {
                Ok(d) => return Ok(d),
                Err(Falta::Fallo(t)) => ultimo = Falta::Fallo(t),
                Err(Falta::NoEsta) => {}
            }
        }
        Err(ultimo)
    }

    fn traer_de(&mut self, direccion: &str, maximo: usize) -> Result<Vec<u8>, Falta> {
        let mut r = self.pedir(direccion, 0)?;
        match r.estado {
            200 => {}
            404 => return Err(Falta::NoEsta),
            n => return Err(Falta::Fallo(format!("{} contestó {}", direccion, n))),
        }
        let mut todo = Vec::new();
        let mut trozo = vec![0u8; 32 * 1024];
        loop {
            let n = r.cuerpo.leer(&mut trozo)?;
            if n == 0 {
                return Ok(todo);
            }
            if todo.len() + n > maximo {
                return Err(Falta::Fallo(format!("{} pasa de {} bytes", direccion, maximo)));
            }
            todo.extend_from_slice(&trozo[..n]);
        }
    }

    /// Deja en `destino` el archivo `ruta`, siguiendo lo ya bajado y cambiando
    /// de espejo cuando uno falla. Con `resumen` (SHA-256 en hexadecimal, que
    /// venga de algo firmado) se comprueba al final; si no coincide, se baja
    /// otra vez desde cero.
    #[allow(clippy::too_many_arguments)]
    pub fn bajar(
        &mut self,
        archivos: &Archivos,
        espejos: &[&str],
        ruta: &str,
        destino: &str,
        maximo: u64,
        resumen: Option<&str>,
        progreso: &mut Progreso,
    ) -> R<()> {
        let disco = |e: archivos::ErrorServicio| format!("{}: {}", destino, e);
        let mut repetir = true;
        loop {
            let mut fallos = 0;
            let mut espejo = 0;
            let mut ultimo = Falta::NoEsta;
            loop {
                progreso.seguir()?;
                let a = archivos.abrir(destino, archivos::protocolo::abrir::LEER | archivos::protocolo::abrir::ESCRIBIR | archivos::protocolo::abrir::CREAR, 0o600).map_err(disco)?;
                let antes = a.atributos.tamano;
                let Some(de) = espejos.get(espejo % espejos.len().max(1)) else { return Err(String::from("no hay espejos")) };
                let direccion = format!("{}{}", de, ruta);
                let hecho = (|| -> Result<(), Falta> {
                    let mut r = self.pedir(&direccion, antes)?;
                    let mut posicion = match r.estado {
                        200 => {
                            a.truncar(0).map_err(disco)?;
                            0
                        }
                        206 if r.desde == antes => antes,
                        // Ya estaba entero (o el archivo cambió: lo dirá el resumen).
                        416 if antes > 0 => return Ok(()),
                        404 => return Err(Falta::NoEsta),
                        n => return Err(Falta::Fallo(format!("{} contestó {}", direccion, n))),
                    };
                    let mut trozo = vec![0u8; 128 * 1024];
                    progreso.va(posicion)?;
                    loop {
                        // TLS entrega de a 16 KiB: se juntan antes de escribir.
                        // Lo juntado se escribe aunque algo falle, para seguir
                        // después desde ahí.
                        let mut hay = 0;
                        let mut acabo = None;
                        while hay < trozo.len() && acabo.is_none() {
                            match r.cuerpo.leer(&mut trozo[hay..]) {
                                Ok(0) => acabo = Some(Ok(())),
                                Ok(n) => {
                                    let fin = posicion.saturating_add((hay + n) as u64);
                                    if fin > maximo {
                                        acabo = Some(Err(Falta::Fallo(format!("{} es más grande de lo que debe", direccion))));
                                    } else {
                                        hay += n;
                                        if let Err(t) = progreso.va(fin) {
                                            acabo = Some(Err(Falta::Fallo(t)));
                                        }
                                    }
                                }
                                Err(t) => acabo = Some(Err(Falta::Fallo(t))),
                            }
                        }
                        if a.escribir_en(posicion, &trozo[..hay]).map_err(disco)? != hay {
                            return Err(Falta::Fallo(format!("{}: no cupo, ¿queda espacio?", destino)));
                        }
                        posicion = posicion.saturating_add(hay as u64);
                        if let Some(fin) = acabo {
                            return fin;
                        }
                    }
                })();
                let Err(falta) = hecho else { break };
                progreso.seguir()?;
                if let Falta::Fallo(_) = falta {
                    ultimo = falta;
                }
                // Si avanzó, la cuenta de fallos vuelve a empezar.
                if a.atributos().map_err(disco)?.tamano > antes { fallos = 0 } else { fallos += 1 }
                if fallos >= VUELTAS * espejos.len() as u32 {
                    return Err(ultimo.texto(ruta));
                }
                espejo += 1;
                nv::hilo::dormir(Duracion::desde_ms(500));
            }
            let Some(esperado) = resumen else { return Ok(()) };
            let real = resumir(archivos, destino)?;
            if real.eq_ignore_ascii_case(esperado) {
                return Ok(());
            }
            archivos.borrar(destino).map_err(disco)?;
            if !repetir {
                return Err(format!("{} no es el que dice el índice firmado (SHA-256 {} en vez de {})", ruta, real, esperado));
            }
            repetir = false;
        }
    }
}

/// El SHA-256 de un archivo, en hexadecimal.
pub fn resumir(archivos: &Archivos, ruta: &str) -> R<String> {
    let mut a = crate::arbol::DeArchivo::abrir(archivos, ruta)?;
    let mut s = Sha256::nuevo();
    let mut trozo = vec![0u8; 128 * 1024];
    loop {
        let n = a.leer(&mut trozo)?;
        if n == 0 {
            break;
        }
        s.agregar(&trozo[..n]);
    }
    let mut r = [0u8; 32];
    s.terminar_en(&mut r);
    Ok(hexa(&r))
}
