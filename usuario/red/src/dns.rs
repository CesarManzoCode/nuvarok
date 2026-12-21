//! El cliente DNS (RFC 1035, 3596, 2181, 2308, 5452): consulta registros A,
//! AAAA y CNAME a los servidores que dio DHCP, con caché que respeta los TTL.
//!
//! Vive en la biblioteca del cliente y no en el servicio `red`: el servicio solo
//! lleva paquetes, y el resolutor usa sus sockets UDP y TCP como cualquier
//! programa. Por eso cada `Resolutor` tiene su propia caché (no la comparten
//! dos procesos); un programa que resuelve mucho crea uno y lo conserva.
//!
//! # Lo que hace
//! - **Consulta** por UDP al primer servidor de `Cliente::dns()` y, si no
//!   contesta (1 s, luego 2 s), al siguiente; si la respuesta viene truncada
//!   (bit TC), repite la consulta por **TCP** (mensaje con prefijo de 2 bytes).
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
//! búsqueda por dominios, `/etc/hosts` ni consultas iterativas.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::Instante;
use nv::tiempo::{Duracion, monotonico, plazo_en};

use crate::cliente::{Cliente, ConexionTcp, DirSocket, ErrorRed, Socket};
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
    fn codigo(self) -> u16 {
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

    /// Resuelve `nombre` para el tipo de registro, esperando como mucho `espera`.
    /// Una respuesta de la caché sale sin tocar la red. Pregunta a los
    /// servidores de `Cliente::dns()` en orden hasta que uno contesta.
    pub fn resolver(&mut self, cliente: &Cliente, nombre: &str, tipo: TipoRegistro, espera: Duracion) -> Result<Resolucion, ErrorDns> {
        let clave = nombre.strip_suffix('.').unwrap_or(nombre).to_ascii_lowercase();
        // Se valida antes que nada: un nombre inválido nunca llega a la caché ni a la red.
        escribir_nombre(&clave, &mut Vec::new())?;
        if let Some(r) = self.buscar(&clave, tipo) {
            return r;
        }
        let plazo = plazo_en(espera);
        let servidores = cliente.dns()?;
        if servidores.is_empty() {
            return Err(ErrorDns::SinServidores);
        }
        let mut ultimo = ErrorDns::TiempoAgotado;
        for s in &servidores {
            match self.preguntar(cliente, s.direccion, &clave, tipo, plazo) {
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
        let clave = nombre.strip_suffix('.').unwrap_or(nombre).to_ascii_lowercase();
        escribir_nombre(&clave, &mut Vec::new())?;
        if let Some(r) = self.buscar(&clave, tipo) {
            return r;
        }
        self.preguntar(cliente, servidor, &clave, tipo, plazo_en(espera))
    }

    fn preguntar(&mut self, cliente: &Cliente, servidor: Ip4, clave: &str, tipo: TipoRegistro, plazo: Instante) -> Result<Resolucion, ErrorDns> {
        match consultar(cliente, DirSocket::v4(servidor, PUERTO_DNS), clave, tipo, plazo)? {
            RespuestaLeida { resultado: Ok(r), .. } => {
                self.consultas += 1;
                self.guardar(clave, tipo, r.ttl_s, Ok(r.clone()));
                Ok(r)
            }
            RespuestaLeida { resultado: Err((e @ (ErrorDns::NoExiste | ErrorDns::SinRegistros), ttl)), .. } => {
                self.consultas += 1;
                self.guardar(clave, tipo, ttl, Err(e));
                Err(e)
            }
            RespuestaLeida { resultado: Err((e, _)), .. } => Err(e),
        }
    }

    /// Las direcciones IPv4 de `nombre`.
    pub fn resolver_ipv4(&mut self, cliente: &Cliente, nombre: &str, espera: Duracion) -> Result<Vec<Ip4>, ErrorDns> {
        let r = self.resolver(cliente, nombre, TipoRegistro::A, espera)?;
        Ok(r.direcciones.iter().filter_map(|d| d.v4()).collect())
    }

    /// Resuelve `nombre` y se conecta por TCP al puerto, probando cada dirección en orden.
    pub fn conectar_tcp(&mut self, cliente: &Cliente, nombre: &str, puerto: u16, opciones: u32, espera: Duracion) -> Result<ConexionTcp, ErrorDns> {
        let direcciones = self.resolver_ipv4(cliente, nombre, espera)?;
        let mut ultimo = ErrorDns::SinRegistros;
        for d in direcciones {
            match cliente.conectar_tcp(DirSocket::v4(d, puerto), None, opciones, espera) {
                Ok(c) => return Ok(c),
                Err(e) => ultimo = ErrorDns::Red(e),
            }
        }
        Err(ultimo)
    }
}

/// Hace una consulta a un servidor: UDP (1 s y 2 s) y, si viene truncada, TCP.
fn consultar(cliente: &Cliente, servidor: DirSocket, nombre: &str, tipo: TipoRegistro, plazo: Instante) -> Result<RespuestaLeida, ErrorDns> {
    let udp = cliente.abrir_udp(0, 0)?;
    let DirIp::V4(ip) = servidor.ip else { return Err(ErrorDns::Red(ErrorRed::FamiliaNoSoportada)) };
    let mut resultado: Result<RespuestaLeida, ErrorDns> = Err(ErrorDns::TiempoAgotado);
    for intento in 0..2u32 {
        let id = identificador();
        let consulta = construir_consulta(id, nombre, tipo)?;
        udp.enviar_a(ip, servidor.puerto, &consulta)?;
        let limite = plazo_en(Duracion::desde_s(u64::from(intento) + 1)).min(plazo);
        match esperar_udp(&udp, ip, servidor.puerto, id, nombre, tipo, limite) {
            Ok(r) => {
                resultado = Ok(r);
                break;
            }
            Err(ErrorDns::TiempoAgotado) => {}
            Err(e) => {
                resultado = Err(e);
                break;
            }
        }
        if monotonico() >= plazo {
            break;
        }
    }
    drop(udp);
    match resultado {
        Ok(r) if r.truncada => consultar_tcp(cliente, servidor, nombre, tipo, plazo),
        otro => otro,
    }
}

/// Espera la respuesta a `id` hasta `limite`; lo que no corresponde (otro origen,
/// otro identificador, basura) se ignora sin cortar la espera.
fn esperar_udp(udp: &Socket, ip: Ip4, puerto: u16, id: u16, nombre: &str, tipo: TipoRegistro, limite: Instante) -> Result<RespuestaLeida, ErrorDns> {
    loop {
        let d = match udp.recibir(limite) {
            Ok(d) => d,
            Err(ErrorRed::Sistema(nv::Error::PlazoVencido)) => return Err(ErrorDns::TiempoAgotado),
            Err(e) => return Err(ErrorDns::Red(e)),
        };
        if d.direccion != ip || d.puerto != puerto {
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
