//! HTTP/1.1 lo justo para IPP, eSCL y WSD (RFC 9112): un pedido con su cuerpo por
//! trozos (`chunked`, para mandar lo que se va generando sin saber su largo) y la
//! respuesta con `Content-Length`, por trozos o hasta que se cierre.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::documento::{Documento, Salida};
use crate::flujo::Flujo;

const MAX_CABECERAS: usize = 32 * 1024;
const TROZO: usize = 32 * 1024;

pub struct Respuesta {
    pub codigo: u16,
    cabeceras: Vec<(String, String)>,
    pub cuerpo: Documento,
}

impl Respuesta {
    pub fn cabecera<'a>(&'a self, nombre: &'a str) -> Option<&'a str> {
        self.cabeceras_de(nombre).next()
    }

    pub fn cabeceras_de<'a>(&'a self, nombre: &'a str) -> impl Iterator<Item = &'a str> {
        self.cabeceras.iter().filter(move |(n, _)| n.eq_ignore_ascii_case(nombre)).map(|(_, v)| v.as_str())
    }
}

/// El cuerpo de un pedido, mientras se escribe.
pub struct Cuerpo<'a> {
    flujo: &'a mut dyn Flujo,
    pendiente: Vec<u8>,
}

impl Cuerpo<'_> {
    fn vaciar(&mut self) -> Result<(), String> {
        if self.pendiente.is_empty() {
            return Ok(());
        }
        // Un trozo: su largo en hexadecimal, los datos y CRLF.
        let mut trozo = format!("{:x}\r\n", self.pendiente.len()).into_bytes();
        trozo.append(&mut self.pendiente);
        trozo.extend_from_slice(b"\r\n");
        self.flujo.escribir(&trozo)
    }
}

impl Salida for Cuerpo<'_> {
    fn poner(&mut self, mut datos: &[u8]) -> Result<(), String> {
        while !datos.is_empty() {
            let n = datos.len().min(TROZO.saturating_sub(self.pendiente.len()));
            let (ya, resto) = datos.split_at(n);
            self.pendiente.extend_from_slice(ya);
            datos = resto;
            if self.pendiente.len() >= TROZO {
                self.vaciar()?;
            }
        }
        Ok(())
    }
}

/// Lo que escribe el cuerpo de un pedido.
pub type Escritor<'a> = dyn FnMut(&mut dyn Salida) -> Result<(), String> + 'a;

pub struct Pedido<'a> {
    pub metodo: &'a str,
    /// El valor de `Host`.
    pub equipo: &'a str,
    pub ruta: &'a str,
    /// El tipo del cuerpo, si lo hay.
    pub tipo: Option<&'a str>,
    /// Si la conexión se cierra al contestar (no por USB, que no se puede).
    pub cerrar: bool,
    /// Lo más que se admite de respuesta.
    pub tope: usize,
    /// El valor de `Authorization`.
    pub autorizacion: Option<&'a str>,
}

struct Lector<'a> {
    flujo: &'a mut dyn Flujo,
    leido: Vec<u8>,
    desde: usize,
}

impl Lector<'_> {
    /// Trae más bytes; `false` si el otro lado cerró.
    fn traer(&mut self) -> Result<bool, String> {
        if self.desde > 0 {
            self.leido.drain(..self.desde);
            self.desde = 0;
        }
        let antes = self.leido.len();
        self.leido.resize(antes + TROZO, 0);
        let n = self.flujo.leer(&mut self.leido[antes..]);
        self.leido.truncate(antes + *n.as_ref().unwrap_or(&0));
        Ok(n? > 0)
    }

    fn resto(&self) -> &[u8] {
        self.leido.get(self.desde..).unwrap_or(&[])
    }

    /// Una línea sin su CRLF.
    fn linea(&mut self) -> Result<String, String> {
        loop {
            if let Some(i) = self.resto().iter().position(|&b| b == b'\n') {
                let mut l = &self.resto()[..i];
                if l.last() == Some(&b'\r') {
                    l = &l[..l.len() - 1];
                }
                let texto = String::from_utf8_lossy(l).into_owned();
                self.desde += i + 1;
                return Ok(texto);
            }
            if self.resto().len() > MAX_CABECERAS {
                return Err(String::from("respuesta HTTP con una línea interminable"));
            }
            if !self.traer()? {
                return Err(String::from("la conexión se cerró a mitad de la respuesta"));
            }
        }
    }

    /// Pasa `n` bytes a `cuerpo`.
    fn pasar(&mut self, mut n: usize, cuerpo: &mut Documento, tope: usize) -> Result<(), String> {
        if n > tope.saturating_sub(cuerpo.largo()) {
            return Err(format!("la respuesta pasa de {} bytes", tope));
        }
        while n > 0 {
            if self.resto().is_empty() && !self.traer()? {
                return Err(String::from("la conexión se cerró a mitad de la respuesta"));
            }
            let m = n.min(self.resto().len());
            cuerpo.agregar(&self.leido[self.desde..self.desde + m])?;
            self.desde += m;
            n -= m;
        }
        Ok(())
    }
}

fn leer_respuesta(flujo: &mut dyn Flujo, metodo: &str, tope: usize) -> Result<Respuesta, String> {
    let mut l = Lector { flujo, leido: Vec::new(), desde: 0 };
    let (codigo, cabeceras) = loop {
        let estado = l.linea()?;
        let codigo: u16 = estado
            .strip_prefix("HTTP/1.")
            .and_then(|r| r.split_whitespace().nth(1))
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| format!("esto no es una respuesta HTTP: «{}»", estado.chars().take(80).collect::<String>()))?;
        let mut cabeceras = Vec::new();
        let mut bytes = 0usize;
        loop {
            let linea = l.linea()?;
            if linea.is_empty() {
                break;
            }
            bytes = bytes.saturating_add(linea.len());
            if bytes > MAX_CABECERAS || cabeceras.len() >= 128 {
                return Err(String::from("la respuesta trae demasiadas cabeceras"));
            }
            if let Some((n, v)) = linea.split_once(':') {
                cabeceras.push((String::from(n.trim()), String::from(v.trim())));
            }
        }
        // «100 Continue» y los demás informativos preceden a la de verdad.
        if codigo >= 200 {
            break (codigo, cabeceras);
        }
    };
    let mut r = Respuesta { codigo, cabeceras, cuerpo: Documento::default() };
    if metodo == "HEAD" || codigo == 204 || codigo == 304 {
        return Ok(r);
    }
    let por_trozos = r.cabecera("Transfer-Encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let largo = r.cabecera("Content-Length").map(|v| v.parse::<usize>());
    if por_trozos {
        loop {
            let linea = l.linea()?;
            let cifras = linea.split(';').next().unwrap_or("").trim();
            let n = usize::from_str_radix(cifras, 16).map_err(|_| format!("trozo HTTP mal formado: «{}»", cifras))?;
            if n == 0 {
                // Las cabeceras finales, hasta la línea vacía.
                for _ in 0..64 {
                    if l.linea()?.is_empty() {
                        break;
                    }
                }
                break;
            }
            l.pasar(n, &mut r.cuerpo, tope)?;
            if !l.linea()?.is_empty() {
                return Err(String::from("trozo HTTP sin su fin"));
            }
        }
    } else if let Some(n) = largo {
        let n = n.map_err(|_| String::from("Content-Length mal formado"))?;
        l.pasar(n, &mut r.cuerpo, tope)?;
    } else {
        loop {
            let n = l.resto().len();
            l.pasar(n, &mut r.cuerpo, tope)?;
            if !l.traer()? {
                break;
            }
        }
    }
    Ok(r)
}

/// Hace un pedido y devuelve la respuesta. Si el equipo corta el envío pero
/// contesta (rechazó el trabajo a mitad), se devuelve lo que contestó.
pub fn pedir(flujo: &mut dyn Flujo, pedido: &Pedido<'_>, cuerpo: Option<&mut Escritor<'_>>) -> Result<Respuesta, String> {
    let mut cabecera = format!("{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: impresion\r\n", pedido.metodo, pedido.ruta, pedido.equipo);
    if let Some(a) = pedido.autorizacion {
        cabecera.push_str(&format!("Authorization: {}\r\n", a));
    }
    if pedido.cerrar {
        cabecera.push_str("Connection: close\r\n");
    }
    if let Some(t) = pedido.tipo {
        cabecera.push_str(&format!("Content-Type: {}\r\n", t));
    }
    if cuerpo.is_some() {
        cabecera.push_str("Transfer-Encoding: chunked\r\n");
    } else if pedido.metodo != "GET" && pedido.metodo != "HEAD" {
        cabecera.push_str("Content-Length: 0\r\n");
    }
    cabecera.push_str("\r\n");
    flujo.escribir(cabecera.as_bytes()).inspect_err(|_| flujo.estropear())?;
    let envio = match cuerpo {
        Some(escribir) => {
            let mut c = Cuerpo { flujo: &mut *flujo, pendiente: Vec::new() };
            let hecho = escribir(&mut c).and_then(|()| c.vaciar());
            hecho.and_then(|()| c.flujo.escribir(b"0\r\n\r\n"))
        }
        None => Ok(()),
    };
    match envio {
        Ok(()) => leer_respuesta(flujo, pedido.metodo, pedido.tope).inspect_err(|_| flujo.estropear()),
        Err(e) => {
            flujo.estropear();
            match leer_respuesta(flujo, pedido.metodo, pedido.tope) {
                Ok(r) if r.codigo >= 300 => Ok(r),
                _ => Err(e),
            }
        }
    }
}
