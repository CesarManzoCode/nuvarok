//! La descarga de un perfil eSIM (GSMA SGP.22, RSP para aparatos de consumo):
//! la eUICC y el servidor del operador (SM-DP+) se autentican entre sí y el
//! equipo lleva los mensajes, por APDU a la tarjeta y por HTTPS al servidor
//! (interfaz ES9+, JSON). Las órdenes a la tarjeta están en `esim`.
//!
//! El certificado del servidor se comprueba siempre. Los SM-DP+ con
//! certificado de la raíz de la GSMA piden darle ese archivo de raíces.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use cripto::sha256::sha256;
use nv::tiempo::{Duracion, plazo_en};
use paquetes::Transporte;
use paquetes::tls::{Conexion, Config};
use paquetes::x509::Raices;
use red::cliente::{Cliente as Red, ConexionTcp};
use red::dns::Resolutor;

use crate::esim::{Euicc, Tarjeta};
use crate::tipos::*;

/// Las raíces públicas con que viene el sistema.
pub const RAICES_PUBLICAS: &[u8] = include_bytes!("../../distribuciones/claves/raices.pem");
const PLAZO: Duracion = Duracion::desde_s(60);
/// Lo más que se acepta de una respuesta (un perfil pasa de los 100 KB).
const TOPE: usize = 4 << 20;
/// El TAC que se declara si el módem no da su IMEI (el de lpac).
const TAC: [u8; 4] = [0x35, 0x29, 0x06, 0x11];

fn mal(que: impl Into<String>) -> ErrorModem {
    ErrorModem::rechazado(que)
}

/// El código de activación: `LPA:1$servidor$identificador[$oid[$pide código]]`.
pub struct Codigo {
    pub servidor: String,
    pub identificador: String,
}

impl Codigo {
    pub fn leer(texto: &str) -> R<Codigo> {
        let t = texto.trim();
        let t = t.strip_prefix("LPA:").or_else(|| t.strip_prefix("lpa:")).unwrap_or(t);
        let mut partes = t.split('$');
        let malo = || ErrorModem::nuevo(Clase::Argumento, "el código de activación es «LPA:1$servidor$identificador»");
        if partes.next() != Some("1") {
            return Err(malo());
        }
        let servidor = partes.next().unwrap_or_default();
        if servidor.is_empty() || !servidor.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
            return Err(malo());
        }
        Ok(Codigo { servidor: String::from(servidor), identificador: String::from(partes.next().unwrap_or_default()) })
    }
}

// --- Base64 (RFC 4648) ----------------------------------------------------------------

const ALFABETO: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn a_base64(d: &[u8]) -> String {
    let mut r = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let v = c.iter().enumerate().fold(0u32, |v, (i, &b)| v | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= c.len() {
                r.push(char::from(ALFABETO[(v >> (18 - 6 * i) & 0x3f) as usize]));
            } else {
                r.push('=');
            }
        }
    }
    r
}

fn de_base64(t: &str) -> R<Vec<u8>> {
    let mut r = Vec::with_capacity(t.len() / 4 * 3);
    let (mut v, mut n) = (0u32, 0u32);
    for b in t.bytes() {
        if b == b'=' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let d = ALFABETO.iter().position(|&a| a == b).ok_or_else(|| ErrorModem::formato("el servidor mandó base64 roto"))?;
        v = (v << 6 | d as u32) & 0x00ff_ffff;
        n += 6;
        if n >= 8 {
            n -= 8;
            r.push((v >> n) as u8);
        }
    }
    Ok(r)
}

// --- JSON (RFC 8259), lo justo -------------------------------------------------------

#[derive(Debug)]
enum Json {
    Texto(String),
    Objeto(Vec<(String, Json)>),
    /// Números, listas, verdadero, falso y nulo: no se usan.
    Otro,
}

impl Json {
    fn de(&self, clave: &str) -> Option<&Json> {
        match self {
            Json::Objeto(o) => o.iter().find(|x| x.0 == clave).map(|x| &x.1),
            _ => None,
        }
    }

    fn texto(&self, clave: &str) -> Option<&str> {
        match self.de(clave) {
            Some(Json::Texto(t)) => Some(t),
            _ => None,
        }
    }
}

struct Lectura<'a>(core::str::Chars<'a>);

impl Lectura<'_> {
    fn siguiente(&mut self) -> Option<char> {
        self.0.find(|c| !c.is_ascii_whitespace())
    }

    fn mirar(&self) -> Option<char> {
        self.0.clone().find(|c| !c.is_ascii_whitespace())
    }

    /// Lo que sigue a la comilla de apertura.
    fn cadena(&mut self) -> Option<String> {
        let mut r = String::new();
        loop {
            match self.0.next()? {
                '"' => return Some(r),
                '\\' => match self.0.next()? {
                    'n' => r.push('\n'),
                    't' => r.push('\t'),
                    'r' => r.push('\r'),
                    'b' | 'f' => {}
                    'u' => {
                        let h: String = self.0.by_ref().take(4).collect();
                        r.push(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).unwrap_or('?'));
                    }
                    c => r.push(c),
                },
                c => r.push(c),
            }
        }
    }

    fn valor(&mut self, hondo: u32) -> Option<Json> {
        if hondo > 16 {
            return None;
        }
        match self.siguiente()? {
            '"' => self.cadena().map(Json::Texto),
            a @ ('{' | '[') => {
                let cierre = if a == '{' { '}' } else { ']' };
                let mut o = Vec::new();
                loop {
                    if self.mirar()? == cierre {
                        self.siguiente();
                        break;
                    }
                    let clave = if a == '{' {
                        if self.siguiente()? != '"' {
                            return None;
                        }
                        let c = self.cadena()?;
                        if self.siguiente()? != ':' {
                            return None;
                        }
                        c
                    } else {
                        String::new()
                    };
                    o.push((clave, self.valor(hondo + 1)?));
                    if self.mirar()? == ',' {
                        self.siguiente();
                    }
                }
                Some(if a == '{' { Json::Objeto(o) } else { Json::Otro })
            }
            _ => {
                while !matches!(self.mirar(), None | Some(',' | '}' | ']')) {
                    self.siguiente();
                }
                Some(Json::Otro)
            }
        }
    }
}

/// Un objeto de textos, escapados.
fn json(campos: &[(&str, &str)]) -> String {
    let mut r = String::from("{");
    for (i, (k, v)) in campos.iter().enumerate() {
        if i > 0 {
            r.push(',');
        }
        r += &format!("\"{}\":\"", k);
        for c in v.chars() {
            match c {
                '"' | '\\' => {
                    r.push('\\');
                    r.push(c);
                }
                c if c < ' ' => r += &format!("\\u{:04x}", c as u32),
                c => r.push(c),
            }
        }
        r.push('"');
    }
    r.push('}');
    r
}

// --- HTTPS ---------------------------------------------------------------------------

struct Tcp(ConexionTcp);

impl Transporte for Tcp {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64> {
        self.0.recibir(destino, plazo_en(PLAZO)).map_err(|_| -1)
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64> {
        self.0.enviar_todo(datos, plazo_en(PLAZO)).map(|()| datos.len()).map_err(|_| -1)
    }
}

/// El cuerpo de una respuesta HTTP/1.1 entera, de trozos o no.
fn cuerpo(r: &[u8]) -> R<(u32, Vec<u8>)> {
    let corte = r.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| mal("respuesta HTTP sin cabeceras"))?;
    let cabeceras = String::from_utf8_lossy(&r[..corte]).to_ascii_lowercase();
    let estado = cabeceras.split_ascii_whitespace().nth(1).and_then(|e| e.parse().ok()).unwrap_or(0);
    let mut resto = &r[corte + 4..];
    if !cabeceras.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked")) {
        return Ok((estado, resto.to_vec()));
    }
    let cortada = || mal("respuesta HTTP cortada");
    let mut salida = Vec::new();
    loop {
        let fin = resto.windows(2).position(|w| w == b"\r\n").ok_or_else(cortada)?;
        let n = core::str::from_utf8(&resto[..fin])
            .ok()
            .and_then(|t| usize::from_str_radix(t.split(';').next().unwrap_or_default().trim(), 16).ok())
            .ok_or_else(cortada)?;
        if n == 0 {
            return Ok((estado, salida));
        }
        let desde = fin + 2;
        let hasta = desde.checked_add(n).ok_or_else(cortada)?;
        salida.extend_from_slice(resto.get(desde..hasta).ok_or_else(cortada)?);
        resto = resto.get(hasta + 2..).ok_or_else(cortada)?;
    }
}

struct Servidor<'a> {
    red: &'a Red,
    resolutor: Resolutor,
    raices: Raices,
    nombre: &'a str,
}

impl Servidor<'_> {
    /// Una petición ES9+. `None` si la función no devuelve nada.
    fn pedir(&mut self, funcion: &str, campos: &[(&str, &str)]) -> R<Option<Json>> {
        let en = |e: String| mal(format!("{}: {}", self.nombre, e));
        let tcp = self
            .resolutor
            .conectar_tcp(self.red, self.nombre, 443, 0, PLAZO)
            .map_err(|e| en(format!("no se pudo conectar: {} (¿hay red?)", e)))?;
        let mut semilla = [0u8; 32];
        nv::llamada::azar_obtener(&mut semilla).map_err(|e| en(format!("sin azar: {}", e.nombre())))?;
        let ahora = (nv::tiempo::pared() / 1_000_000_000).max(0) as u64;
        let config = Config { nombre: self.nombre, raices: &self.raices, ahora, semilla };
        let mut tls = Conexion::conectar(Tcp(tcp), &config).map_err(|e| en(format!("{}", e)))?;
        let datos = json(campos);
        let peticion = format!(
            "POST /gsma/rsp2/es9plus/{} HTTP/1.1\r\nHost: {}\r\nUser-Agent: gsma-rsp-lpad\r\n\
             X-Admin-Protocol: gsma/rsp/v2.2.2\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{}",
            funcion,
            self.nombre,
            datos.len(),
            datos
        );
        let mut resto = peticion.as_bytes();
        while !resto.is_empty() {
            let n = tls.escribir(resto).map_err(|c| en(format!("no se pudo enviar (código {})", c)))?;
            if n == 0 {
                return Err(en(String::from("no se pudo enviar")));
            }
            resto = resto.get(n..).unwrap_or_default();
        }
        let mut todo = Vec::new();
        let mut parte = vec![0u8; 16 * 1024];
        loop {
            match tls.recibir(&mut parte) {
                Ok(0) => break,
                Ok(n) => todo.extend_from_slice(&parte[..n]),
                Err(e) if todo.is_empty() => return Err(en(format!("{}", e))),
                Err(_) => break,
            }
            if todo.len() > TOPE {
                return Err(en(String::from("la respuesta no termina")));
            }
        }
        let (estado, texto) = cuerpo(&todo)?;
        if estado / 100 != 2 {
            return Err(en(format!("{} contestó {}", funcion, estado)));
        }
        if texto.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        let texto = core::str::from_utf8(&texto).map_err(|_| en(String::from("la respuesta no es texto")))?;
        let j = Lectura(texto.chars()).valor(0).ok_or_else(|| en(String::from("la respuesta no es JSON")))?;
        let resultado = j.de("header").and_then(|h| h.de("functionExecutionStatus"));
        if let Some(r) = resultado
            && r.texto("status").is_some_and(|s| !s.starts_with("Executed"))
        {
            let d = r.de("statusCodeData");
            let campo = |c| d.and_then(|d| d.texto(c)).unwrap_or("?");
            return Err(en(format!(
                "{}: el servidor lo rechaza: {} {} {}",
                funcion,
                campo("subjectCode"),
                campo("reasonCode"),
                d.and_then(|d| d.texto("message")).unwrap_or_default()
            )));
        }
        Ok(Some(j))
    }
}

fn campo<'a>(j: &'a Option<Json>, clave: &str) -> R<&'a str> {
    j.as_ref().and_then(|j| j.texto(clave)).ok_or_else(|| mal(format!("el servidor no mandó «{}»", clave)))
}

/// Baja el perfil del código de activación a la eUICC. Devuelve su ICCID si la
/// eUICC lo dice. `raices`: PEM. `avance` cuenta por dónde va.
#[allow(clippy::too_many_arguments)]
pub fn descargar(
    tarjeta: &mut dyn Tarjeta,
    red: &Red,
    codigo: &str,
    confirmacion: Option<&str>,
    imei: &str,
    raices: &[u8],
    avance: &mut dyn FnMut(&str),
) -> R<String> {
    let codigo = Codigo::leer(codigo)?;
    let mut confianza = Raices::nuevas();
    if confianza.agregar_pem(raices) == 0 {
        return Err(mal("no hay ninguna raíz de confianza"));
    }
    let mut s = Servidor { red, resolutor: Resolutor::nuevo(), raices: confianza, nombre: &codigo.servidor };
    let mut euicc = Euicc::abrir(tarjeta)?;

    avance("la eUICC y el servidor se autentican");
    let reto = a_base64(&euicc.reto()?);
    let info = a_base64(&euicc.info()?);
    let inicio = s.pedir(
        "initiateAuthentication",
        &[("smdpAddress", &codigo.servidor), ("euiccChallenge", &reto), ("euiccInfo1", &info)],
    )?;
    let transaccion = String::from(campo(&inicio, "transactionId")?);
    let firmado = de_base64(campo(&inicio, "serverSigned1")?)?;
    let firma = de_base64(campo(&inicio, "serverSignature1")?)?;
    let raiz = de_base64(campo(&inicio, "euiccCiPKIdToBeUsed")?)?;
    let certificado = de_base64(campo(&inicio, "serverCertificate")?)?;
    let tac = tac(imei).unwrap_or(TAC);
    let respuesta = euicc.autenticar([&firmado, &firma, &raiz, &certificado], &codigo.identificador, tac)?;

    let cliente = s.pedir(
        "authenticateClient",
        &[("transactionId", &transaccion), ("authenticateServerResponse", &a_base64(&respuesta))],
    )?;
    let firmado = de_base64(campo(&cliente, "smdpSigned2")?)?;
    let firma = de_base64(campo(&cliente, "smdpSignature2")?)?;
    let certificado = de_base64(campo(&cliente, "smdpCertificate")?)?;
    let hash = match Euicc::<dyn Tarjeta>::pide_codigo(&firmado)? {
        Some(id) => {
            let c = confirmacion
                .filter(|c| !c.is_empty())
                .ok_or_else(|| ErrorModem::nuevo(Clase::Argumento, "este perfil pide el código de confirmación"))?;
            let mut d = sha256(c.as_bytes()).to_vec();
            d.extend_from_slice(&id);
            Some(sha256(&d))
        }
        None => None,
    };

    avance("se pide el perfil");
    let preparado = euicc.preparar(&firmado, &firma, hash.as_ref().map(<[u8; 32]>::as_slice), &certificado)?;
    let paquete = s.pedir(
        "getBoundProfilePackage",
        &[("transactionId", &transaccion), ("prepareDownloadResponse", &a_base64(&preparado))],
    )?;
    let paquete = de_base64(campo(&paquete, "boundProfilePackage")?)?;

    avance("se instala en la eUICC");
    let instalado = euicc.cargar(&paquete)?;
    // El servidor tiene que saber cómo acabó; si no se puede avisar, queda
    // pendiente en la eUICC.
    match s.pedir("handleNotification", &[("pendingNotification", &a_base64(&instalado.aviso))]) {
        Ok(_) => {
            if let Err(e) = euicc.quitar_aviso(instalado.numero) {
                avance(&format!("el aviso sigue pendiente: {}", e));
            }
        }
        Err(e) => avance(&format!("no se pudo avisar al servidor: {}", e)),
    }
    instalado.resultado.map(|()| instalado.iccid)
}

/// Los cuatro primeros bytes del IMEI en BCD: su TAC.
fn tac(imei: &str) -> Option<[u8; 4]> {
    let d = imei.as_bytes().get(..8)?;
    if !d.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut r = [0u8; 4];
    for (r, par) in r.iter_mut().zip(d.chunks_exact(2)) {
        *r = (par[0] - b'0') | (par[1] - b'0') << 4;
    }
    Some(r)
}
