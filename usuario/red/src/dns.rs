//! El cliente DNS (RFC 1035, 3596, 2181, 2308, 5452): consulta registros A,
//! AAAA y CNAME a los servidores que dieron DHCP, DHCPv6 o los anuncios de router
//! (RDNSS), de las dos familias, con caché que respeta los TTL.
//!
//! Vive en la biblioteca del cliente y no en el servicio `red`: el servicio solo
//! lleva paquetes, y el resolutor usa sus sockets UDP y TCP como cualquier
//! programa. Cada `Resolutor` tiene su caché propia y, detrás, la **caché
//! compartida** que guarda el servicio `red` (operaciones `CACHE_DNS_*`): lo que
//! un proceso resolvió lo encuentra otro sin volver a la red. El servicio solo
//! guarda bytes (nombre, tipo, vida y valor); el formato del valor es de este
//! módulo.
//!
//! # Lo que hace
//! - **Consulta** por UDP al primer servidor de `Cliente::dns_ip()` (IPv4 o IPv6) y, si no
//!   contesta (1 s, luego 2 s), al siguiente; si la respuesta viene truncada
//!   (bit TC), repite la consulta por **TCP** (mensaje con prefijo de 2 bytes).
//! - **Las dos familias**: `resolver_direcciones` pide A y AAAA; `conectar_tcp` ordena
//!   las candidatas con la política de la pila (RFC 6724), alterna las familias
//!   (RFC 8305 4) y las prueba en ese orden, con un plazo corto por intento
//!   mientras queden otras (en la idea de RFC 8305, sin intentos en paralelo).
//! - **Lista de búsqueda** (RFC 3397, 8106, 3646; la regla de `ndots` = 1 de los
//!   resolutores de siempre): `resolver_ipv4`, `resolver_ipv6`, `resolver_direcciones` y
//!   `conectar_tcp` completan un nombre con los dominios que dieron DHCP, DHCPv6 y los
//!   anuncios de router (`Cliente::dominios()`): un nombre sin puntos prueba primero
//!   con cada dominio y al final solo; uno con puntos, solo y luego con cada dominio;
//!   uno que termina en «.» es absoluto y no se completa. Se pasa al siguiente
//!   candidato cuando el servidor dice que no existe o que no tiene registros. `resolver`
//!   y `resolver_en*` consultan siempre el nombre tal cual.
//! - **Defensas** (RFC 5452): puerto de origen aleatorio (lo elige el servicio al
//!   azar), identificador de 16 bits sacado del generador criptográfico, y solo se
//!   acepta una respuesta que venga de la dirección y el puerto del servidor
//!   consultado, con el mismo identificador y la misma pregunta (sin distinguir
//!   mayúsculas).
//! - **Lectura** de respuestas con punteros de compresión (acotados: solo
//!   hacia atrás y con tope de saltos), cadenas de CNAME de hasta 8 pasos y
//!   solo los registros que de verdad cuelgan del nombre preguntado.
//! - **Caché** con el TTL del registro (el menor de la cadena, entre 1 s y 1 día)
//!   y caché negativa (RFC 2308) con el mínimo del SOA que acompaña a «no existe»
//!   o «sin registros» (hasta 1 hora).
//!
//! # Lo que no hace
//! DNSSEC, EDNS (por eso una respuesta UDP cabe en 512 bytes y lo grande va por
//! TCP), nombres con caracteres no ASCII (hay que darlos ya en punycode),
//! `/etc/hosts` ni consultas iterativas.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::Instante;
use nv::tiempo::{Duracion, monotonico, plazo_en};

use crate::cliente::{Cliente, ConexionTcp, DirSocket, ErrorRed, SocketIp};
use crate::protocolo::{EntradaDnsIp, familia};
use crate::trama::{DirIp, Ip4, Ip6};

/// Puerto de DNS.
pub const PUERTO_DNS: u16 = 53;
/// Cuántas respuestas de la caché se guardan como mucho.
const MAX_CACHE: usize = 256;
/// TTL máximo y mínimo que se respetan (segundos).
const TTL_MAXIMO: u32 = 86_400;
const TTL_MINIMO: u32 = 1;
/// TTL máximo de una respuesta negativa (segundos).
const TTL_NEGATIVO_MAXIMO: u32 = 3_600;
/// Pasos de CNAME que se siguen como mucho.
const MAX_CNAME: usize = 8;
/// Registros de respuesta que se leen como mucho.
const MAX_REGISTROS: usize = 128;
/// Saltos de compresión que se siguen como mucho en un nombre.
const MAX_SALTOS: usize = 32;

/// Tipos de registro (`QTYPE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoRegistro {
    A,
    Cname,
    Aaaa,
}

impl TipoRegistro {
    /// El código de `QTYPE`.
    pub fn codigo(self) -> u16 {
        match self {
            TipoRegistro::A => 1,
            TipoRegistro::Cname => 5,
            TipoRegistro::Aaaa => 28,
        }
    }
}

/// Por qué falló una resolución.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorDns {
    /// El nombre no se puede escribir en una consulta (vacío, etiqueta de más de 63 bytes, más de 253 en total, bytes no admitidos).
    NombreInvalido,
    /// La respuesta está mal formada o no corresponde a la pregunta.
    Formato,
    /// El servidor dice que el nombre no existe (NXDOMAIN).
    NoExiste,
    /// El nombre existe, pero no tiene registros de ese tipo.
    SinRegistros,
    /// El servidor contestó un error (SERVFAIL, REFUSED…): el código.
    Servidor(u8),
    /// No hay servidores DNS (la red no los dio).
    SinServidores,
    /// Ningún servidor contestó a tiempo.
    TiempoAgotado,
    /// Falló la red (sin enlace, sin ruta, sin socket…).
    Red(ErrorRed),
}

impl From<ErrorRed> for ErrorDns {
    fn from(e: ErrorRed) -> ErrorDns {
        ErrorDns::Red(e)
    }
}

impl core::fmt::Display for ErrorDns {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorDns::NombreInvalido => f.write_str("nombre inválido"),
            ErrorDns::Formato => f.write_str("respuesta DNS mal formada"),
            ErrorDns::NoExiste => f.write_str("el nombre no existe"),
            ErrorDns::SinRegistros => f.write_str("el nombre no tiene registros de ese tipo"),
            ErrorDns::Servidor(c) => write!(f, "el servidor contestó un error (código {})", c),
            ErrorDns::SinServidores => f.write_str("no hay servidores DNS"),
            ErrorDns::TiempoAgotado => f.write_str("ningún servidor DNS contestó a tiempo"),
            ErrorDns::Red(e) => write!(f, "falló la red: {}", e),
        }
    }
}

/// Lo que se resolvió.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolucion {
    /// El nombre al que se llegó siguiendo los CNAME (el preguntado si no hubo).
    pub canonico: String,
    /// Los CNAME recorridos, en orden.
    pub cadena: Vec<String>,
    /// Las direcciones, en el orden en que vinieron.
    pub direcciones: Vec<DirIp>,
    /// Segundos que se puede confiar en esto.
    pub ttl_s: u32,
}

// --- Códec -------------------------------------------------------------------------------------

/// Escribe un nombre como etiquetas (`3www6ejemplo3com0`).
fn escribir_nombre(nombre: &str, salida: &mut Vec<u8>) -> Result<(), ErrorDns> {
    let nombre = nombre.strip_suffix('.').unwrap_or(nombre);
    if nombre.is_empty() || nombre.len() > 253 {
        return Err(ErrorDns::NombreInvalido);
    }
    for etiqueta in nombre.split('.') {
        let b = etiqueta.as_bytes();
        if b.is_empty() || b.len() > 63 {
            return Err(ErrorDns::NombreInvalido);
        }
        // Letras, dígitos, guion y guion bajo (que se ve en nombres de servicio).
        if !b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_') {
            return Err(ErrorDns::NombreInvalido);
        }
        salida.push(b.len() as u8);
        salida.extend_from_slice(b);
    }
    salida.push(0);
    Ok(())
}

/// Arma una consulta: cabecera (RD = 1), una pregunta, clase IN.
pub fn construir_consulta(id: u16, nombre: &str, tipo: TipoRegistro) -> Result<Vec<u8>, ErrorDns> {
    let mut m = Vec::with_capacity(32 + nombre.len());
    m.extend_from_slice(&id.to_be_bytes());
    m.extend_from_slice(&0x0100u16.to_be_bytes());
    m.extend_from_slice(&1u16.to_be_bytes());
    m.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    escribir_nombre(nombre, &mut m)?;
    m.extend_from_slice(&tipo.codigo().to_be_bytes());
    m.extend_from_slice(&1u16.to_be_bytes());
    Ok(m)
}

/// Lee un nombre en `m` desde `pos`. Devuelve el nombre en minúsculas (sin el
/// punto final) y la posición que sigue al nombre en su lugar original. Los
/// punteros solo van hacia atrás (a un lugar anterior al que se está leyendo),
/// así que no hay bucles; además se limitan los saltos.
fn leer_nombre(m: &[u8], mut pos: usize) -> Result<(String, usize), ErrorDns> {
    let mut nombre = String::new();
    let mut siguiente: Option<usize> = None;
    let mut saltos = 0;
    loop {
        let largo = usize::from(*m.get(pos).ok_or(ErrorDns::Formato)?);
        match largo & 0xc0 {
            0x00 => {
                if largo == 0 {
                    pos += 1;
                    break;
                }
                let etiqueta = m.get(pos + 1..pos + 1 + largo).ok_or(ErrorDns::Formato)?;
                if !nombre.is_empty() {
                    nombre.push('.');
                }
                for c in etiqueta {
                    nombre.push(char::from(c.to_ascii_lowercase()));
                }
                if nombre.len() > 253 {
                    return Err(ErrorDns::Formato);
                }
                pos += 1 + largo;
            }
            0xc0 => {
                let b2 = usize::from(*m.get(pos + 1).ok_or(ErrorDns::Formato)?);
                let destino = ((largo & 0x3f) << 8) | b2;
                if destino >= pos {
                    return Err(ErrorDns::Formato);
                }
                if siguiente.is_none() {
                    siguiente = Some(pos + 2);
                }
                saltos += 1;
                if saltos > MAX_SALTOS {
                    return Err(ErrorDns::Formato);
                }
                pos = destino;
            }
            _ => return Err(ErrorDns::Formato),
        }
    }
    Ok((nombre, siguiente.unwrap_or(pos)))
}

#[derive(Debug)]
enum Datos {
    A(Ip4),
    Aaaa(Ip6),
    Cname(String),
    /// Mínimo del SOA (para la caché negativa).
    Soa(u32),
    Otro,
}

struct Registro {
    nombre: String,
    ttl: u32,
    datos: Datos,
}

fn u16_en(m: &[u8], pos: usize) -> Result<u16, ErrorDns> {
    Ok(u16::from_be_bytes([*m.get(pos).ok_or(ErrorDns::Formato)?, *m.get(pos + 1).ok_or(ErrorDns::Formato)?]))
}

fn u32_en(m: &[u8], pos: usize) -> Result<u32, ErrorDns> {
    Ok(u32::from_be_bytes([
        *m.get(pos).ok_or(ErrorDns::Formato)?,
        *m.get(pos + 1).ok_or(ErrorDns::Formato)?,
        *m.get(pos + 2).ok_or(ErrorDns::Formato)?,
        *m.get(pos + 3).ok_or(ErrorDns::Formato)?,
    ]))
}

fn leer_registro(m: &[u8], pos: usize) -> Result<(Registro, usize), ErrorDns> {
    let (nombre, p) = leer_nombre(m, pos)?;
    let tipo = u16_en(m, p)?;
    let clase = u16_en(m, p + 2)?;
    let ttl = u32_en(m, p + 4)?;
    let largo = usize::from(u16_en(m, p + 8)?);
    let datos_pos = p + 10;
    let datos = m.get(datos_pos..datos_pos + largo).ok_or(ErrorDns::Formato)?;
    let fin = datos_pos + largo;
    if clase != 1 {
        return Ok((Registro { nombre, ttl, datos: Datos::Otro }, fin));
    }
    // Un TTL con el bit alto puesto cuenta como 0 (RFC 2181 8).
    let ttl = if ttl > 0x7fff_ffff { 0 } else { ttl };
    let d = match tipo {
        1 => {
            if largo != 4 {
                return Err(ErrorDns::Formato);
            }
            Datos::A([datos[0], datos[1], datos[2], datos[3]])
        }
        28 => {
            if largo != 16 {
                return Err(ErrorDns::Formato);
            }
            let mut a = [0u8; 16];
            a.copy_from_slice(datos);
            Datos::Aaaa(a)
        }
        5 => Datos::Cname(leer_nombre(m, datos_pos)?.0),
        6 => {
            let (_, p1) = leer_nombre(m, datos_pos)?;
            let (_, p2) = leer_nombre(m, p1)?;
            // serial, refresh, retry, expire, minimum
            Datos::Soa(u32_en(m, p2 + 16)?)
        }
        _ => Datos::Otro,
    };
    Ok((Registro { nombre, ttl, datos: d }, fin))
}

/// Lo que dice una respuesta bien formada.
#[derive(Debug)]
pub struct RespuestaLeida {
    /// Vino truncada (bit TC): hay que repetir por TCP.
    pub truncada: bool,
    /// El resultado: lo resuelto, o por qué no hay (con el TTL de la caché negativa).
    pub resultado: Result<Resolucion, (ErrorDns, u32)>,
}

/// Lee la respuesta a la consulta `id`/`nombre`/`tipo`. `Err(Formato)` si no es
/// la respuesta que se esperaba (identificador o pregunta distintos) o está
/// mal formada.
pub fn leer_respuesta(m: &[u8], id: u16, nombre: &str, tipo: TipoRegistro) -> Result<RespuestaLeida, ErrorDns> {
    if m.len() < 12 || u16_en(m, 0)? != id {
        return Err(ErrorDns::Formato);
    }
    let banderas = u16_en(m, 2)?;
    // Debe ser una respuesta (QR) a una consulta normal (opcode 0).
    if banderas & 0x8000 == 0 || (banderas >> 11) & 0xf != 0 {
        return Err(ErrorDns::Formato);
    }
    let truncada = banderas & 0x0200 != 0;
    let rcode = (banderas & 0xf) as u8;
    let preguntas = usize::from(u16_en(m, 4)?);
    let respuestas = usize::from(u16_en(m, 6)?);
    let autoridad = usize::from(u16_en(m, 8)?);
    if preguntas != 1 {
        return Err(ErrorDns::Formato);
    }
    let (qnombre, mut pos) = leer_nombre(m, 12)?;
    let qtipo = u16_en(m, pos)?;
    let qclase = u16_en(m, pos + 2)?;
    pos += 4;
    let esperado = nombre.strip_suffix('.').unwrap_or(nombre).to_ascii_lowercase();
    if qnombre != esperado || qtipo != tipo.codigo() || qclase != 1 {
        return Err(ErrorDns::Formato);
    }
    if truncada {
        return Ok(RespuestaLeida { truncada: true, resultado: Err((ErrorDns::Formato, 0)) });
    }
    if respuestas > MAX_REGISTROS || autoridad > MAX_REGISTROS {
        return Err(ErrorDns::Formato);
    }
    let mut registros: Vec<Registro> = Vec::with_capacity(respuestas);
    for _ in 0..respuestas {
        let (r, p) = leer_registro(m, pos)?;
        pos = p;
        registros.push(r);
    }
    let mut ttl_negativo = 0u32;
    for _ in 0..autoridad {
        let (r, p) = leer_registro(m, pos)?;
        pos = p;
        if let Datos::Soa(minimo) = r.datos {
            ttl_negativo = r.ttl.min(minimo).min(TTL_NEGATIVO_MAXIMO);
        }
    }
    if rcode == 3 {
        return Ok(RespuestaLeida { truncada: false, resultado: Err((ErrorDns::NoExiste, ttl_negativo)) });
    }
    if rcode != 0 {
        return Ok(RespuestaLeida { truncada: false, resultado: Err((ErrorDns::Servidor(rcode), 0)) });
    }
    // Se sigue la cadena de CNAME desde el nombre preguntado; solo cuenta lo que cuelga de ella.
    let mut actual = esperado;
    let mut cadena: Vec<String> = Vec::new();
    let mut ttl = u32::MAX;
    for _ in 0..MAX_CNAME {
        let siguiente = registros.iter().find_map(|r| match &r.datos {
            Datos::Cname(destino) if r.nombre == actual => Some((destino.clone(), r.ttl)),
            _ => None,
        });
        match siguiente {
            Some((destino, t)) => {
                ttl = ttl.min(t);
                cadena.push(destino.clone());
                actual = destino;
            }
            None => break,
        }
    }
    let mut direcciones: Vec<DirIp> = Vec::new();
    for r in registros.iter().filter(|r| r.nombre == actual) {
        let d = match (&r.datos, tipo) {
            (Datos::A(a), TipoRegistro::A) => DirIp::V4(*a),
            (Datos::Aaaa(a), TipoRegistro::Aaaa) => DirIp::V6(*a),
            _ => continue,
        };
        ttl = ttl.min(r.ttl);
        if !direcciones.contains(&d) {
            direcciones.push(d);
        }
    }
    if tipo == TipoRegistro::Cname {
        // Se preguntó por el CNAME mismo: la cadena es la respuesta.
        if cadena.is_empty() {
            return Ok(RespuestaLeida { truncada: false, resultado: Err((ErrorDns::SinRegistros, ttl_negativo)) });
        }
        return Ok(RespuestaLeida {
            truncada: false,
            resultado: Ok(Resolucion { canonico: actual, cadena, direcciones, ttl_s: ttl.clamp(TTL_MINIMO, TTL_MAXIMO) }),
        });
    }
    if direcciones.is_empty() {
        return Ok(RespuestaLeida { truncada: false, resultado: Err((ErrorDns::SinRegistros, ttl_negativo)) });
    }
    Ok(RespuestaLeida {
        truncada: false,
        resultado: Ok(Resolucion { canonico: actual, cadena, direcciones, ttl_s: ttl.clamp(TTL_MINIMO, TTL_MAXIMO) }),
    })
}

// --- Resolutor ---------------------------------------------------------------------------------

/// Plazo que se le da a cada intento de conexión mientras queden otras candidatas.
const PLAZO_INTENTO_S: u64 = 3;
/// Lo que se espera a un servidor DNS mientras quede otro a quien preguntar. Al último se le da todo
/// el plazo: el DNS de un celular puede tardar varios segundos en la primera consulta (E-212).
const PLAZO_SERVIDOR_S: u64 = 3;
/// Lo más que se deja pasar entre dos envíos de la misma consulta.
const REENVIO_MAXIMO_S: u64 = 4;

/// Alterna las familias de una lista ya ordenada (RFC 8305 4): la primera de la familia que va
/// primero, la primera de la otra, la segunda de la primera… y lo que sobre de una al final, cada
/// familia en su orden. Así un camino roto en una familia no hace esperar un intento por cada
/// dirección suya antes de probar la otra (E-130).
fn alternar_familias(orden: Vec<DirSocket>) -> Vec<DirSocket> {
    let Some(primera) = orden.first() else { return orden };
    let es_v6 = |d: &DirSocket| matches!(d.ip, DirIp::V6(_));
    let preferida_v6 = es_v6(primera);
    let (mut a, mut b): (Vec<DirSocket>, Vec<DirSocket>) = orden.into_iter().partition(|d| es_v6(d) == preferida_v6);
    let mut fuera = Vec::with_capacity(a.len() + b.len());
    a.reverse();
    b.reverse();
    loop {
        match (a.pop(), b.pop()) {
            (None, None) => return fuera,
            (x, y) => {
                fuera.extend(x);
                fuera.extend(y);
            }
        }
    }
}

/// El valor que se guarda en la caché compartida: un byte de clase (0 resolución, 1 no existe, 2 sin
/// registros), y en una resolución el nombre canónico, la cadena de CNAME y las direcciones.
fn codificar_cache(r: &Result<Resolucion, ErrorDns>) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    match r {
        Ok(res) => {
            v.push(0);
            v.push(res.canonico.len() as u8);
            v.extend_from_slice(res.canonico.as_bytes());
            v.push(res.cadena.len() as u8);
            for c in &res.cadena {
                v.push(c.len() as u8);
                v.extend_from_slice(c.as_bytes());
            }
            v.push(res.direcciones.len().min(255) as u8);
            for d in res.direcciones.iter().take(255) {
                match d {
                    DirIp::V4(a) => {
                        v.push(4);
                        v.extend_from_slice(a);
                    }
                    DirIp::V6(a) => {
                        v.push(6);
                        v.extend_from_slice(a);
                    }
                }
            }
        }
        Err(ErrorDns::NoExiste) => v.push(1),
        Err(ErrorDns::SinRegistros) => v.push(2),
        Err(_) => return None,
    }
    Some(v)
}

fn decodificar_cache(b: &[u8], ttl_s: u32) -> Option<Result<Resolucion, ErrorDns>> {
    fn texto(b: &[u8], pos: &mut usize) -> Option<String> {
        let n = usize::from(*b.get(*pos)?);
        let t = b.get(*pos + 1..*pos + 1 + n)?;
        *pos += 1 + n;
        core::str::from_utf8(t).ok().map(String::from)
    }
    match *b.first()? {
        1 => Some(Err(ErrorDns::NoExiste)),
        2 => Some(Err(ErrorDns::SinRegistros)),
        0 => {
            let mut pos = 1;
            let canonico = texto(b, &mut pos)?;
            let n = usize::from(*b.get(pos)?);
            pos += 1;
            let mut cadena = Vec::new();
            for _ in 0..n {
                cadena.push(texto(b, &mut pos)?);
            }
            let n = usize::from(*b.get(pos)?);
            pos += 1;
            let mut direcciones = Vec::new();
            for _ in 0..n {
                let f = *b.get(pos)?;
                match f {
                    4 => {
                        let a = b.get(pos + 1..pos + 5)?;
                        direcciones.push(DirIp::V4([a[0], a[1], a[2], a[3]]));
                        pos += 5;
                    }
                    6 => {
                        let mut a = [0u8; 16];
                        a.copy_from_slice(b.get(pos + 1..pos + 17)?);
                        direcciones.push(DirIp::V6(a));
                        pos += 17;
                    }
                    _ => return None,
                }
            }
            Some(Ok(Resolucion { canonico, cadena, direcciones, ttl_s: ttl_s.max(1) }))
        }
        _ => None,
    }
}

/// El servidor DNS de una entrada del servicio (una de enlace local lleva su interfaz como ámbito).
fn servidor_de(e: &EntradaDnsIp) -> Option<DirSocket> {
    match e.familia {
        familia::IPV4 => Some(DirSocket::v4([e.direccion[0], e.direccion[1], e.direccion[2], e.direccion[3]], PUERTO_DNS)),
        familia::IPV6 => {
            let enlace_local = e.direccion[0] == 0xfe && e.direccion[1] & 0xc0 == 0x80;
            Some(DirSocket::v6_ambito(e.direccion, PUERTO_DNS, if enlace_local { e.interfaz } else { 0 }))
        }
        _ => None,
    }
}

struct EntradaCache {
    nombre: String,
    tipo: TipoRegistro,
    expira: i64,
    resultado: Result<Resolucion, ErrorDns>,
}

/// Un resolutor con su caché.
pub struct Resolutor {
    cache: Vec<EntradaCache>,
    /// Consultas que fueron a la red y respuestas que salieron de la caché (para ver si sirve).
    pub consultas: u32,
    pub aciertos: u32,
}

impl Default for Resolutor {
    fn default() -> Resolutor {
        Resolutor::nuevo()
    }
}

fn identificador() -> u16 {
    let mut b = [0u8; 2];
    if nv::llamada::azar_obtener(&mut b).is_err() {
        let t = monotonico() as u64;
        b = [(t >> 3) as u8, (t >> 11) as u8];
    }
    u16::from_le_bytes(b)
}

impl Resolutor {
    pub fn nuevo() -> Resolutor {
        Resolutor { cache: Vec::new(), consultas: 0, aciertos: 0 }
    }

    /// Vacía la caché.
    pub fn olvidar(&mut self) {
        self.cache.clear();
    }

    /// Cuántas respuestas guarda la caché.
    pub fn en_cache(&self) -> usize {
        self.cache.len()
    }

    fn buscar(&mut self, nombre: &str, tipo: TipoRegistro) -> Option<Result<Resolucion, ErrorDns>> {
        let ahora = monotonico();
        self.cache.retain(|e| e.expira > ahora);
        let e = self.cache.iter().find(|e| e.tipo == tipo && e.nombre == nombre)?;
        self.aciertos += 1;
        let mut r = e.resultado.clone();
        // El TTL que se informa es lo que le queda a la entrada.
        if let Ok(res) = &mut r {
            res.ttl_s = (((e.expira - ahora) / 1_000_000_000) as u32).max(1);
        }
        Some(r)
    }

    fn guardar(&mut self, nombre: &str, tipo: TipoRegistro, ttl_s: u32, resultado: Result<Resolucion, ErrorDns>) {
        if ttl_s == 0 {
            return;
        }
        let ahora = monotonico();
        self.cache.retain(|e| e.expira > ahora && !(e.tipo == tipo && e.nombre == nombre));
        if self.cache.len() >= MAX_CACHE {
            // Sale la que vence primero.
            if let Some(k) = (0..self.cache.len()).min_by_key(|k| self.cache[*k].expira) {
                self.cache.remove(k);
            }
        }
        self.cache.push(EntradaCache { nombre: nombre.into(), tipo, expira: ahora + i64::from(ttl_s) * 1_000_000_000, resultado });
    }

    /// Lo que la caché compartida del servicio sabe de `nombre` y `tipo`.
    fn buscar_compartida(&mut self, cliente: &Cliente, nombre: &str, tipo: TipoRegistro) -> Option<Result<Resolucion, ErrorDns>> {
        let (valor, vida) = cliente.cache_dns_buscar(u32::from(tipo.codigo()), nombre).ok().flatten()?;
        let r = decodificar_cache(&valor, vida)?;
        self.aciertos += 1;
        Some(r)
    }

    fn guardar_compartida(&self, cliente: &Cliente, nombre: &str, tipo: TipoRegistro, ttl_s: u32, resultado: &Result<Resolucion, ErrorDns>) {
        if let Some(valor) = codificar_cache(resultado) {
            let _ = cliente.cache_dns_guardar(u32::from(tipo.codigo()), nombre, &valor, ttl_s);
        }
    }

    /// Resuelve `nombre` para el tipo de registro, esperando como mucho `espera`.
    /// Una respuesta de la caché (la propia o la compartida) sale sin tocar la red.
    /// Pregunta a los servidores de `Cliente::dns_ip()` en orden hasta que uno contesta.
    pub fn resolver(&mut self, cliente: &Cliente, nombre: &str, tipo: TipoRegistro, espera: Duracion) -> Result<Resolucion, ErrorDns> {
        let clave = nombre.strip_suffix('.').unwrap_or(nombre).to_ascii_lowercase();
        // Se valida antes que nada: un nombre inválido nunca llega a la caché ni a la red.
        escribir_nombre(&clave, &mut Vec::new())?;
        if let Some(r) = self.buscar(&clave, tipo) {
            return r;
        }
        if let Some(r) = self.buscar_compartida(cliente, &clave, tipo) {
            return r;
        }
        let plazo = plazo_en(espera);
        let servidores = cliente.dns_ip()?;
        if servidores.is_empty() {
            return Err(ErrorDns::SinServidores);
        }
        let mut ultimo = ErrorDns::TiempoAgotado;
        let servidores: Vec<DirSocket> = servidores.iter().filter_map(servidor_de).collect();
        for (k, s) in servidores.iter().enumerate() {
            let limite = if k + 1 < servidores.len() { plazo_en(Duracion::desde_s(PLAZO_SERVIDOR_S)).min(plazo) } else { plazo };
            match self.preguntar(cliente, *s, &clave, tipo, limite, plazo) {
                Ok(r) => return Ok(r),
                Err(e @ (ErrorDns::NoExiste | ErrorDns::SinRegistros)) => return Err(e),
                // SERVFAIL, REFUSED, sin respuesta…: se prueba con el siguiente servidor.
                Err(e) => ultimo = e,
            }
            if monotonico() >= plazo {
                return Err(ErrorDns::TiempoAgotado);
            }
        }
        Err(ultimo)
    }

    /// Como `resolver`, pero a un solo servidor (el que se dice) y sin pasar
    /// por los de `Cliente::dns()`. Lo usan las pruebas para consultar al
    /// servidor que dio DHCP y no a otro.
    pub fn resolver_en(&mut self, cliente: &Cliente, servidor: Ip4, nombre: &str, tipo: TipoRegistro, espera: Duracion) -> Result<Resolucion, ErrorDns> {
        self.resolver_en_ip(cliente, DirSocket::v4(servidor, PUERTO_DNS), nombre, tipo, espera)
    }

    /// Como `resolver_en`, con un servidor de cualquiera de las dos familias (`servidor.puerto` es el
    /// puerto al que se consulta).
    pub fn resolver_en_ip(&mut self, cliente: &Cliente, servidor: DirSocket, nombre: &str, tipo: TipoRegistro, espera: Duracion) -> Result<Resolucion, ErrorDns> {
        let clave = nombre.strip_suffix('.').unwrap_or(nombre).to_ascii_lowercase();
        escribir_nombre(&clave, &mut Vec::new())?;
        if let Some(r) = self.buscar(&clave, tipo) {
            return r;
        }
        let plazo = plazo_en(espera);
        self.preguntar(cliente, servidor, &clave, tipo, plazo, plazo)
    }

    fn preguntar(&mut self, cliente: &Cliente, servidor: DirSocket, clave: &str, tipo: TipoRegistro, limite_udp: Instante, plazo: Instante) -> Result<Resolucion, ErrorDns> {
        match consultar(cliente, servidor, clave, tipo, limite_udp, plazo)? {
            RespuestaLeida { resultado: Ok(r), .. } => {
                self.consultas += 1;
                self.guardar(clave, tipo, r.ttl_s, Ok(r.clone()));
                self.guardar_compartida(cliente, clave, tipo, r.ttl_s, &Ok(r.clone()));
                Ok(r)
            }
            RespuestaLeida { resultado: Err((e @ (ErrorDns::NoExiste | ErrorDns::SinRegistros), ttl)), .. } => {
                self.consultas += 1;
                self.guardar(clave, tipo, ttl, Err(e));
                self.guardar_compartida(cliente, clave, tipo, ttl, &Err(e));
                Err(e)
            }
            RespuestaLeida { resultado: Err((e, _)), .. } => Err(e),
        }
    }

    /// Los nombres que se prueban para `nombre` según la lista de búsqueda (en el orden en que se
    /// prueban). Un nombre que termina en «.» es absoluto; uno sin puntos va primero con cada
    /// dominio y al final solo; uno con puntos, solo y después con cada dominio. Los que no se
    /// pueden escribir como nombre (muy largos al completarlos) se saltan.
    pub fn candidatos(&self, cliente: &Cliente, nombre: &str) -> Vec<String> {
        let absoluto = nombre.ends_with('.');
        let base = nombre.strip_suffix('.').unwrap_or(nombre).to_ascii_lowercase();
        if absoluto || base.is_empty() {
            return alloc::vec![base];
        }
        let dominios: Vec<String> = cliente.dominios().map(|l| l.iter().map(|e| e.nombre_texto()).collect()).unwrap_or_default();
        let mut completos: Vec<String> = Vec::new();
        for d in &dominios {
            let c = alloc::format!("{}.{}", base, d);
            if escribir_nombre(&c, &mut Vec::new()).is_ok() && !completos.contains(&c) {
                completos.push(c);
            }
        }
        let mut lista: Vec<String> = Vec::new();
        if base.contains('.') {
            lista.push(base);
            lista.extend(completos);
        } else {
            lista.extend(completos);
            lista.push(base);
        }
        lista
    }

    /// Como `resolver`, probando los candidatos de la lista de búsqueda: sigue con el siguiente
    /// mientras el servidor diga que no existe o que no hay registros de ese tipo.
    pub fn resolver_buscando(&mut self, cliente: &Cliente, nombre: &str, tipo: TipoRegistro, espera: Duracion) -> Result<Resolucion, ErrorDns> {
        let mut ultimo = ErrorDns::NoExiste;
        for c in self.candidatos(cliente, nombre) {
            match self.resolver(cliente, &c, tipo, espera) {
                Ok(r) => return Ok(r),
                Err(e @ (ErrorDns::NoExiste | ErrorDns::SinRegistros | ErrorDns::NombreInvalido)) => ultimo = e,
                Err(e) => return Err(e),
            }
        }
        Err(ultimo)
    }

    /// Como `resolver_buscando`, pero a un solo servidor (el que se dice), como `resolver_en_ip`.
    pub fn resolver_buscando_en(&mut self, cliente: &Cliente, servidor: DirSocket, nombre: &str, tipo: TipoRegistro, espera: Duracion) -> Result<Resolucion, ErrorDns> {
        let mut ultimo = ErrorDns::NoExiste;
        for c in self.candidatos(cliente, nombre) {
            match self.resolver_en_ip(cliente, servidor, &c, tipo, espera) {
                Ok(r) => return Ok(r),
                Err(e @ (ErrorDns::NoExiste | ErrorDns::SinRegistros | ErrorDns::NombreInvalido)) => ultimo = e,
                Err(e) => return Err(e),
            }
        }
        Err(ultimo)
    }

    /// Las direcciones IPv4 de `nombre` (con la lista de búsqueda).
    pub fn resolver_ipv4(&mut self, cliente: &Cliente, nombre: &str, espera: Duracion) -> Result<Vec<Ip4>, ErrorDns> {
        let r = self.resolver_buscando(cliente, nombre, TipoRegistro::A, espera)?;
        Ok(r.direcciones.iter().filter_map(|d| d.v4()).collect())
    }

    /// Las direcciones IPv6 de `nombre` (registros AAAA, con la lista de búsqueda).
    pub fn resolver_ipv6(&mut self, cliente: &Cliente, nombre: &str, espera: Duracion) -> Result<Vec<Ip6>, ErrorDns> {
        let r = self.resolver_buscando(cliente, nombre, TipoRegistro::Aaaa, espera)?;
        Ok(r.direcciones.iter().filter_map(|d| if let DirIp::V6(a) = d { Some(*a) } else { None }).collect())
    }

    /// Las direcciones de `nombre` de las dos familias (AAAA y A), las IPv6 primero y cada familia en
    /// el orden en que vinieron, con la lista de búsqueda: se pasa al siguiente candidato si el
    /// anterior no dio ninguna. Falla solo si ningún candidato dio direcciones, con el error de la
    /// consulta A del último.
    pub fn resolver_direcciones(&mut self, cliente: &Cliente, nombre: &str, espera: Duracion) -> Result<Vec<DirIp>, ErrorDns> {
        let mut ultimo = ErrorDns::SinRegistros;
        for c in self.candidatos(cliente, nombre) {
            match self.resolver_direcciones_de(cliente, &c, espera) {
                Ok(l) => return Ok(l),
                Err(e @ (ErrorDns::NoExiste | ErrorDns::SinRegistros | ErrorDns::NombreInvalido)) => ultimo = e,
                Err(e) => return Err(e),
            }
        }
        Err(ultimo)
    }

    /// Las direcciones de un nombre exacto (sin lista de búsqueda).
    fn resolver_direcciones_de(&mut self, cliente: &Cliente, nombre: &str, espera: Duracion) -> Result<Vec<DirIp>, ErrorDns> {
        let inicio = monotonico();
        // La mitad para AAAA: si nadie la contesta, a la consulta A le queda con qué esperar.
        let aaaa = self.resolver(cliente, nombre, TipoRegistro::Aaaa, Duracion::desde_ns(espera.como_ns() / 2));
        // Lo que se gastó en AAAA no se vuelve a dar a la consulta A.
        let usado = Duracion::desde_ns((monotonico() - inicio).max(0) as u64);
        let a = self.resolver(cliente, nombre, TipoRegistro::A, espera.resta_saturada(usado).suma_saturada(Duracion::desde_ms(200)));
        let mut lista: Vec<DirIp> = Vec::new();
        if let Ok(r) = &aaaa {
            lista.extend(r.direcciones.iter().copied());
        }
        if let Ok(r) = &a {
            lista.extend(r.direcciones.iter().copied());
        }
        if lista.is_empty() {
            return Err(a.err().or(aaaa.err()).unwrap_or(ErrorDns::SinRegistros));
        }
        Ok(lista)
    }

    /// Resuelve `nombre` (A y AAAA) y se conecta por TCP al puerto. Las direcciones se ordenan con la
    /// política de la pila (RFC 6724: las que no tienen cómo salir quedan fuera), se alternan las
    /// familias (RFC 8305 4: la primera de la familia preferida, luego la primera de la otra, y así;
    /// E-130) y se prueban una tras otra: cada intento espera hasta 3 s mientras queden otras, y el
    /// último, lo que reste de `espera`.
    pub fn conectar_tcp(&mut self, cliente: &Cliente, nombre: &str, puerto: u16, opciones: u32, espera: Duracion) -> Result<ConexionTcp, ErrorDns> {
        let limite = plazo_en(espera);
        let direcciones = self.resolver_direcciones(cliente, nombre, espera)?;
        let candidatas: Vec<DirSocket> = direcciones.iter().map(|d| DirSocket::de_ip(*d, puerto)).collect();
        let orden: Vec<DirSocket> = match cliente.ordenar_direcciones(&candidatas) {
            Ok(o) => alternar_familias(o.into_iter().map(|c| c.destino).collect()),
            Err(e) => return Err(ErrorDns::Red(e)),
        };
        if orden.is_empty() {
            return Err(ErrorDns::Red(ErrorRed::SinRuta));
        }
        let mut ultimo = ErrorDns::SinRegistros;
        for (k, destino) in orden.iter().enumerate() {
            let quedan = (limite - monotonico()).max(0) as u64;
            if k > 0 && quedan == 0 {
                break;
            }
            let hay_mas = k + 1 < orden.len();
            let restante = Duracion::desde_ns(quedan.max(1_000_000));
            let este = if hay_mas { restante.min(Duracion::desde_s(PLAZO_INTENTO_S)) } else { restante };
            match cliente.conectar_tcp(*destino, None, opciones, este) {
                Ok(c) => return Ok(c),
                Err(e) => ultimo = ErrorDns::Red(e),
            }
        }
        Err(ultimo)
    }
}

/// Hace una consulta a un servidor: por UDP hasta `limite_udp` y, si viene truncada, por TCP hasta
/// `plazo`. La consulta se repite a 1, 2, 4, 4… s, siempre la misma (mismo identificador y mismo
/// puerto): así vale la respuesta a cualquiera de los envíos, aunque llegue tarde (E-212).
fn consultar(cliente: &Cliente, servidor: DirSocket, nombre: &str, tipo: TipoRegistro, limite_udp: Instante, plazo: Instante) -> Result<RespuestaLeida, ErrorDns> {
    let fam = match servidor.ip {
        DirIp::V4(_) => familia::IPV4,
        DirIp::V6(_) => familia::IPV6,
    };
    let udp = cliente.abrir_udp_ip(0, 0, u32::from(fam))?;
    let id = identificador();
    let consulta = construir_consulta(id, nombre, tipo)?;
    let mut espera_s = 1;
    let resultado = loop {
        udp.enviar_a(servidor, &consulta)?;
        let limite = plazo_en(Duracion::desde_s(espera_s)).min(limite_udp);
        match esperar_udp(&udp, servidor.ip, servidor.puerto, id, nombre, tipo, limite) {
            Err(ErrorDns::TiempoAgotado) if monotonico() < limite_udp => espera_s = (espera_s * 2).min(REENVIO_MAXIMO_S),
            r => break r,
        }
    };
    drop(udp);
    match resultado {
        Ok(r) if r.truncada => consultar_tcp(cliente, servidor, nombre, tipo, plazo),
        otro => otro,
    }
}

/// Espera la respuesta a `id` hasta `limite`; lo que no corresponde (otro origen,
/// otro identificador, basura) se ignora sin cortar la espera.
fn esperar_udp(udp: &SocketIp, ip: DirIp, puerto: u16, id: u16, nombre: &str, tipo: TipoRegistro, limite: Instante) -> Result<RespuestaLeida, ErrorDns> {
    loop {
        let d = match udp.recibir(limite) {
            Ok(d) => d,
            Err(ErrorRed::Sistema(nv::Error::PlazoVencido)) => return Err(ErrorDns::TiempoAgotado),
            Err(e) => return Err(ErrorDns::Red(e)),
        };
        if d.remoto.ip != ip || d.remoto.puerto != puerto {
            continue;
        }
        match leer_respuesta(&d.datos, id, nombre, tipo) {
            Ok(r) => return Ok(r),
            Err(_) => continue,
        }
    }
}

/// La consulta por TCP (RFC 7766): dos bytes de largo antes de cada mensaje.
fn consultar_tcp(cliente: &Cliente, servidor: DirSocket, nombre: &str, tipo: TipoRegistro, plazo: Instante) -> Result<RespuestaLeida, ErrorDns> {
    let mut c = cliente.conectar_tcp(servidor, None, crate::protocolo::opciones_tcp::SIN_RETRASO, Duracion::desde_s(5))?;
    let id = identificador();
    let consulta = construir_consulta(id, nombre, tipo)?;
    let mut msg = Vec::with_capacity(consulta.len() + 2);
    msg.extend_from_slice(&(consulta.len() as u16).to_be_bytes());
    msg.extend_from_slice(&consulta);
    c.enviar_todo(&msg, plazo)?;
    let mut cab = [0u8; 2];
    leer_exacto(&mut c, &mut cab, plazo)?;
    let largo = usize::from(u16::from_be_bytes(cab));
    if largo < 12 {
        return Err(ErrorDns::Formato);
    }
    let mut cuerpo = alloc::vec![0u8; largo];
    leer_exacto(&mut c, &mut cuerpo, plazo)?;
    let r = leer_respuesta(&cuerpo, id, nombre, tipo)?;
    let _ = c.cerrar_escritura(plazo);
    Ok(r)
}

fn leer_exacto(c: &mut ConexionTcp, destino: &mut [u8], plazo: Instante) -> Result<(), ErrorDns> {
    let mut hecho = 0;
    while hecho < destino.len() {
        let n = match c.recibir(&mut destino[hecho..], plazo) {
            Ok(n) => n,
            Err(ErrorRed::Sistema(nv::Error::PlazoVencido)) => return Err(ErrorDns::TiempoAgotado),
            Err(e) => return Err(ErrorDns::Red(e)),
        };
        if n == 0 {
            return Err(ErrorDns::Formato);
        }
        hecho += n;
    }
    Ok(())
}
