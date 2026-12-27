//! Cliente TLS 1.3 (RFC 8446) y 1.2 (RFC 5246, solo ECDHE con AEAD) sobre un
//! `Transporte`. `conectar` comprueba siempre el certificado del servidor: no
//! hay forma de pedir que no. `conectar_con` es para quien no habla con un sitio
//! de internet (802.1X): decide de qué se fía, puede presentar un certificado de
//! cliente y sacar claves de la sesión. Sin reanudación de sesiones ni
//! renegociación.

mod identidad;
mod registro;

pub use self::identidad::{ErrorIdentidad, Identidad};

use alloc::vec;
use alloc::vec::Vec;

use cripto::ec::{self, Curva};
use cripto::hash::Hash;
use cripto::{hkdf, x25519};

use self::registro::{ALERTA, CAMBIO, Canal, DATOS, MANEJO, Proteccion};
use crate::x509::{self, Certificado, ClavePublica, ErrorCert, Esquema, Raices};
use crate::{Error, Leer, Transporte};

/// Lo que devuelve `Transporte` sobre una `Conexion` cuando falló algo de TLS
/// (qué fue, en `Conexion::fallo`).
pub const FALLO_TLS: i64 = i64::MIN;

const MENSAJE_MAXIMO: usize = 1 << 17;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorTls {
    /// El código del transporte.
    Transporte(i64),
    /// La conexión se cortó sin despedirse.
    Cortado,
    Protocolo(&'static str),
    /// El servidor mandó esta alerta.
    Alerta(u8),
    Certificado(ErrorCert),
    /// Un registro o una firma que no son de quien deberían.
    Autenticidad,
}

impl core::fmt::Display for ErrorTls {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorTls::Transporte(c) => write!(f, "falló la conexión (código {c})"),
            ErrorTls::Cortado => f.write_str("la conexión se cortó sin terminar"),
            ErrorTls::Protocolo(que) => write!(f, "TLS: {que}"),
            ErrorTls::Alerta(n) => write!(f, "TLS: el servidor cortó con la alerta {n}"),
            ErrorTls::Certificado(e) => write!(f, "TLS: {e}"),
            ErrorTls::Autenticidad => f.write_str("TLS: los datos de la conexión no son auténticos"),
        }
    }
}

pub struct Config<'a> {
    /// El dominio o la dirección a la que se conecta.
    pub nombre: &'a str,
    pub raices: &'a Raices,
    /// Segundos Unix.
    pub ahora: u64,
    /// 32 bytes del generador de azar del sistema, nuevos en cada conexión:
    /// de ellos salen las claves de la sesión.
    pub semilla: [u8; 32],
}

/// En qué se basa la confianza en el servidor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confianza {
    /// La cadena llega a una raíz y el certificado es para `Config::nombre`.
    Nombre,
    /// La cadena llega a una raíz; el nombre no se mira.
    Raiz,
    /// El certificado del servidor tiene este SHA-256, y nada más.
    Huella([u8; 32]),
    /// No se comprueba quién es (solo que tiene la clave de su certificado).
    /// Quien lo pide tiene que habérselo dicho a la persona.
    Ninguna,
}

/// Lo que cambia respecto de una conexión corriente.
pub struct Opciones<'a> {
    pub confianza: Confianza,
    /// Con qué identificarse si el servidor lo pide; sin ella se contesta vacío.
    pub identidad: Option<&'a Identidad>,
    /// El protocolo que se anuncia por ALPN.
    pub alpn: Option<&'a [u8]>,
}

impl Default for Opciones<'_> {
    fn default() -> Self {
        Opciones { confianza: Confianza::Nombre, identidad: None, alpn: Some(b"http/1.1") }
    }
}

/// De dónde salen las claves que piden otros protocolos.
struct Exportador {
    hash: Hash,
    tls13: bool,
    /// El secreto maestro (1.2) o el del exportador (1.3).
    secreto: Vec<u8>,
    /// El azar del cliente y el del servidor, solo en 1.2.
    azares: Vec<u8>,
}

impl Drop for Exportador {
    fn drop(&mut self) {
        cripto::borrar(&mut self.secreto);
    }
}

#[derive(Clone, Copy)]
struct Suite {
    id: u16,
    tls13: bool,
    hash: Hash,
    chacha: bool,
    /// En 1.2, qué firma el servidor.
    ecdsa: bool,
}

impl Suite {
    fn largo_clave(&self) -> usize {
        if self.chacha || self.hash == Hash::Sha384 { 32 } else { 16 }
    }
}

const fn suite(id: u16, tls13: bool, hash: Hash, chacha: bool, ecdsa: bool) -> Suite {
    Suite { id, tls13, hash, chacha, ecdsa }
}

/// En orden de preferencia.
const SUITES: [Suite; 9] = [
    suite(0x1301, true, Hash::Sha256, false, false),
    suite(0x1303, true, Hash::Sha256, true, false),
    suite(0x1302, true, Hash::Sha384, false, false),
    suite(0xc02b, false, Hash::Sha256, false, true),
    suite(0xc02f, false, Hash::Sha256, false, false),
    suite(0xc02c, false, Hash::Sha384, false, true),
    suite(0xc030, false, Hash::Sha384, false, false),
    suite(0xcca9, false, Hash::Sha256, true, true),
    suite(0xcca8, false, Hash::Sha256, true, false),
];

const X25519: u16 = 29;
const P256: u16 = 23;

/// El `random` con el que un ServerHello pide repetir el saludo.
const REPITA: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11,
    0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

fn expandir_etiqueta(h: Hash, secreto: &[u8], etiqueta: &[u8], contexto: &[u8], largo: usize) -> Result<Vec<u8>, ErrorTls> {
    let mut info = Vec::with_capacity(10 + etiqueta.len() + contexto.len());
    info.extend_from_slice(&(largo as u16).to_be_bytes());
    info.push((6 + etiqueta.len()) as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(etiqueta);
    info.push(contexto.len() as u8);
    info.extend_from_slice(contexto);
    hkdf::expandir(h, secreto, &info, largo).map_err(|_| ErrorTls::Protocolo("derivación de claves"))
}

/// El `Derive-Secret` de 1.3 sobre lo que va de la conversación.
fn derivar(h: Hash, secreto: &[u8], etiqueta: &[u8], dicho: &[u8]) -> Result<Vec<u8>, ErrorTls> {
    expandir_etiqueta(h, secreto, etiqueta, &h.resumir(&[dicho]), h.largo())
}

fn terminado_13(h: Hash, secreto: &[u8], dicho: &[u8]) -> Result<Vec<u8>, ErrorTls> {
    let clave = expandir_etiqueta(h, secreto, b"finished", &[], h.largo())?;
    Ok(h.hmac(&clave, &[&h.resumir(&[dicho])]))
}

/// La función pseudoaleatoria de 1.2.
fn prf(h: Hash, secreto: &[u8], etiqueta: &[u8], semilla: &[u8], largo: usize) -> Vec<u8> {
    let mut a = h.hmac(secreto, &[etiqueta, semilla]);
    let mut r = Vec::with_capacity(largo + h.largo());
    while r.len() < largo {
        r.extend_from_slice(&h.hmac(secreto, &[&a, etiqueta, semilla]));
        a = h.hmac(secreto, &[&a]);
    }
    r.truncate(largo);
    r
}

/// Lee los campos de un mensaje.
struct Lector<'a>(&'a [u8]);

const MAL: ErrorTls = ErrorTls::Protocolo("mensaje mal formado");

impl<'a> Lector<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], ErrorTls> {
        let (a, b) = self.0.split_at_checked(n).ok_or(MAL)?;
        self.0 = b;
        Ok(a)
    }

    fn entero(&mut self, n: usize) -> Result<usize, ErrorTls> {
        Ok(self.tomar(n)?.iter().fold(0, |a, &b| (a << 8) | usize::from(b)))
    }

    /// Un vector con su largo de `n` bytes delante.
    fn vector(&mut self, n: usize) -> Result<&'a [u8], ErrorTls> {
        let l = self.entero(n)?;
        self.tomar(l)
    }

    fn final_(&self) -> Result<(), ErrorTls> {
        if self.0.is_empty() { Ok(()) } else { Err(MAL) }
    }
}

/// `datos` con su largo de `n` bytes delante.
fn vector(salida: &mut Vec<u8>, n: usize, datos: &[u8]) {
    salida.extend_from_slice(&(datos.len() as u32).to_be_bytes()[4 - n..]);
    salida.extend_from_slice(datos);
}

fn mensaje(tipo: u8, cuerpo: &[u8]) -> Vec<u8> {
    let mut m = vec![tipo];
    vector(&mut m, 3, cuerpo);
    m
}

fn saludo(nombre: &str, azar: &[u8], sesion: &[u8], grupo: u16, clave: &[u8], galleta: Option<&[u8]>, alpn: Option<&[u8]>) -> Vec<u8> {
    let mut c = vec![3, 3];
    c.extend_from_slice(azar);
    vector(&mut c, 1, sesion);
    let suites: Vec<u8> = SUITES.iter().flat_map(|s| s.id.to_be_bytes()).collect();
    vector(&mut c, 2, &suites);
    c.extend_from_slice(&[1, 0]);
    let mut ext = Vec::new();
    let mut extension = |tipo: u16, datos: &[u8]| {
        ext.extend_from_slice(&tipo.to_be_bytes());
        vector(&mut ext, 2, datos);
    };
    // El nombre del servidor, si no es una dirección.
    if !nombre.is_empty() && x509::nombre::direccion(nombre).is_none() {
        let mut uno = vec![0];
        vector(&mut uno, 2, nombre.strip_suffix('.').unwrap_or(nombre).as_bytes());
        let mut lista = Vec::new();
        vector(&mut lista, 2, &uno);
        extension(0, &lista);
    }
    extension(10, &[0, 4, 0, X25519 as u8, 0, P256 as u8]);
    extension(11, &[1, 0]);
    // ECDSA, Ed25519, RSA-PSS y RSA PKCS#1 (este solo para 1.2 y cadenas).
    let firmas: [u16; 9] = [0x0403, 0x0503, 0x0807, 0x0804, 0x0805, 0x0806, 0x0401, 0x0501, 0x0601];
    let mut lista = Vec::new();
    vector(&mut lista, 2, &firmas.iter().flat_map(|f| f.to_be_bytes()).collect::<Vec<u8>>());
    extension(13, &lista);
    if let Some(p) = alpn {
        let mut uno = Vec::new();
        vector(&mut uno, 1, p);
        let mut lista = Vec::new();
        vector(&mut lista, 2, &uno);
        extension(16, &lista);
    }
    extension(23, &[]);
    extension(43, &[4, 3, 4, 3, 3]);
    let mut entrada = grupo.to_be_bytes().to_vec();
    vector(&mut entrada, 2, clave);
    let mut compartidas = Vec::new();
    vector(&mut compartidas, 2, &entrada);
    extension(51, &compartidas);
    if let Some(g) = galleta {
        let mut v = Vec::new();
        vector(&mut v, 2, g);
        extension(44, &v);
    }
    extension(0xff01, &[0]);
    vector(&mut c, 2, &ext);
    mensaje(1, &c)
}

struct HolaServidor<'a> {
    azar: &'a [u8],
    sesion: &'a [u8],
    suite: u16,
    /// La versión elegida en la extensión, si la trae.
    version: Option<usize>,
    grupo: Option<u16>,
    clave: &'a [u8],
    galleta: Option<&'a [u8]>,
    secreto_extendido: bool,
}

fn leer_hola(cuerpo: &[u8]) -> Result<HolaServidor<'_>, ErrorTls> {
    let mut l = Lector(cuerpo);
    if l.entero(2)? != 0x0303 {
        return Err(ErrorTls::Protocolo("el servidor no habla TLS 1.2 ni 1.3"));
    }
    let azar = l.tomar(32)?;
    let sesion = l.vector(1)?;
    let suite = l.entero(2)? as u16;
    if l.entero(1)? != 0 {
        return Err(ErrorTls::Protocolo("el servidor pide comprimir"));
    }
    let mut h = HolaServidor {
        azar,
        sesion,
        suite,
        version: None,
        grupo: None,
        clave: &[],
        galleta: None,
        secreto_extendido: false,
    };
    if l.0.is_empty() {
        return Ok(h);
    }
    let mut ext = Lector(l.vector(2)?);
    l.final_()?;
    while !ext.0.is_empty() {
        let tipo = ext.entero(2)?;
        let mut d = Lector(ext.vector(2)?);
        match tipo {
            23 => h.secreto_extendido = true,
            43 => h.version = Some(d.entero(2)?),
            44 => h.galleta = Some(d.vector(2)?),
            51 => {
                h.grupo = Some(d.entero(2)? as u16);
                // Al pedir repetir solo nombra el grupo.
                if !d.0.is_empty() {
                    h.clave = d.vector(2)?;
                }
            }
            0xff01 => {
                if !d.vector(1)?.is_empty() {
                    return Err(ErrorTls::Protocolo("renegociación que no se pidió"));
                }
            }
            _ => {}
        }
    }
    Ok(h)
}

/// Las claves efímeras del cliente, derivadas de la semilla.
struct Efimeras {
    x25519: [u8; 32],
    p256: Vec<u8>,
}

impl Efimeras {
    fn publica(&self, grupo: u16) -> Result<Vec<u8>, ErrorTls> {
        match grupo {
            X25519 => Ok(x25519::publica(&self.x25519).to_vec()),
            P256 => ec::publica(Curva::P256, &self.p256).ok_or(ErrorTls::Protocolo("clave efímera inválida")),
            _ => Err(ErrorTls::Protocolo("grupo que no se ofreció")),
        }
    }

    fn acordar(&self, grupo: u16, otra: &[u8]) -> Result<Vec<u8>, ErrorTls> {
        let secreto = match grupo {
            X25519 => otra.try_into().ok().and_then(|o| x25519::acordar(&self.x25519, o)).map(|s| s.to_vec()),
            P256 => ec::acordar(Curva::P256, &self.p256, otra),
            _ => None,
        };
        secreto.ok_or(ErrorTls::Protocolo("la clave del servidor no es válida"))
    }
}

fn firma_tls(id: usize, tls13: bool, clave: &ClavePublica) -> Option<Esquema> {
    let curva = match clave {
        ClavePublica::Ec(c, _) => Some(*c),
        _ => None,
    };
    Some(match id {
        0x0401 if !tls13 => Esquema::Pkcs1(Hash::Sha256),
        0x0501 if !tls13 => Esquema::Pkcs1(Hash::Sha384),
        0x0601 if !tls13 => Esquema::Pkcs1(Hash::Sha512),
        0x0804 => Esquema::Pss(Hash::Sha256, 32),
        0x0805 => Esquema::Pss(Hash::Sha384, 48),
        0x0806 => Esquema::Pss(Hash::Sha512, 64),
        // En 1.3 el número dice también la curva.
        0x0403 if !tls13 || curva == Some(Curva::P256) => Esquema::Ecdsa(Hash::Sha256),
        0x0503 if !tls13 || curva == Some(Curva::P384) => Esquema::Ecdsa(Hash::Sha384),
        0x0807 => Esquema::Ed25519,
        _ => return None,
    })
}

/// La lista de certificados; en 1.3 cada uno trae sus extensiones.
fn leer_cadena(cuerpo: &[u8], tls13: bool) -> Result<Vec<Certificado>, ErrorTls> {
    let mut l = Lector(cuerpo);
    if tls13 && !l.vector(1)?.is_empty() {
        return Err(MAL);
    }
    let mut lista = Lector(l.vector(3)?);
    l.final_()?;
    let mut cadena = Vec::new();
    let mut cuantos = 0;
    while !lista.0.is_empty() {
        let der = lista.vector(3)?;
        if tls13 {
            lista.vector(2)?;
        }
        cuantos += 1;
        if cuantos > 16 {
            return Err(ErrorTls::Protocolo("cadena de certificados demasiado larga"));
        }
        match Certificado::leer(der) {
            Ok(c) => cadena.push(c),
            // Un intermedio que no se entiende puede sobrar; el del servidor no.
            Err(e) if cuantos == 1 => return Err(ErrorTls::Certificado(e)),
            Err(_) => {}
        }
    }
    Ok(cadena)
}

/// El certificado del servidor tal como llegó, el primero de la lista.
fn primer_der(cuerpo: &[u8], tls13: bool) -> Result<&[u8], ErrorTls> {
    let mut l = Lector(cuerpo);
    if tls13 {
        l.vector(1)?;
    }
    Lector(l.vector(3)?).vector(3)
}

/// Decide si el servidor es de fiar; devuelve su clave y la huella de su
/// certificado.
fn aceptar_servidor(
    cuerpo: &[u8],
    tls13: bool,
    config: &Config<'_>,
    confianza: Confianza,
) -> Result<(ClavePublica, [u8; 32]), ErrorTls> {
    let cadena = leer_cadena(cuerpo, tls13)?;
    let huella = cripto::sha256(primer_der(cuerpo, tls13)?);
    let publica = match confianza {
        Confianza::Nombre => x509::verificar_cadena(&cadena, config.raices, config.nombre, config.ahora),
        Confianza::Raiz => x509::verificar_sin_nombre(&cadena, config.raices, config.ahora),
        Confianza::Huella(h) if h != huella => Err(ErrorCert::Desconocido),
        Confianza::Huella(_) | Confianza::Ninguna => cadena.first().map(|c| c.publica.clone()).ok_or(ErrorCert::Formato),
    };
    Ok((publica.map_err(ErrorTls::Certificado)?, huella))
}

/// Los esquemas de firma de una lista de dos en dos bytes.
fn esquemas(mut l: Lector<'_>) -> Result<Vec<u16>, ErrorTls> {
    let mut r = Vec::new();
    while !l.0.is_empty() {
        r.push(l.entero(2)? as u16);
    }
    Ok(r)
}

/// El azar de la firma del cliente, propio de esta conexión.
fn azar_de_firma(config: &Config<'_>) -> Result<Vec<u8>, ErrorTls> {
    let clave = hkdf::extraer(Hash::Sha256, b"paquetes tls", &config.semilla);
    hkdf::expandir(Hash::Sha256, &clave, b"firma", 96).map_err(|_| ErrorTls::Protocolo("derivación de claves"))
}

/// El saludo: el canal y lo que se lleva dicho.
struct Apreton<T: Transporte> {
    canal: Canal<T>,
    /// Bytes de mensajes recibidos que aún no se usan.
    pendiente: Vec<u8>,
    dicho: Vec<u8>,
    tolera_cambio: bool,
    ignorados: u32,
}

impl<T: Transporte> Apreton<T> {
    fn decir(&mut self, m: &[u8]) -> Result<(), ErrorTls> {
        self.dicho.extend_from_slice(m);
        self.canal.enviar(MANEJO, m)
    }

    /// El mensaje que sigue (tipo y cuerpo). Todavía no entra en `dicho`.
    fn oir(&mut self) -> Result<(u8, Vec<u8>), ErrorTls> {
        loop {
            if let [_, a, b, c, ..] = self.pendiente[..] {
                let largo = usize::from(a) << 16 | usize::from(b) << 8 | usize::from(c);
                if largo > MENSAJE_MAXIMO || self.dicho.len() > 4 * MENSAJE_MAXIMO {
                    return Err(ErrorTls::Protocolo("saludo demasiado largo"));
                }
                if self.pendiente.len() >= 4 + largo {
                    let resto = self.pendiente.split_off(4 + largo);
                    let mut m = core::mem::replace(&mut self.pendiente, resto);
                    let tipo = m[0];
                    m.drain(..4);
                    return Ok((tipo, m));
                }
            }
            match self.canal.recibir()? {
                (MANEJO, d) if !d.is_empty() => self.pendiente.extend_from_slice(&d),
                (CAMBIO, d) if self.tolera_cambio && d == [1] && self.ignorados < 4 => self.ignorados += 1,
                (ALERTA, d) => return Err(ErrorTls::Alerta(d.get(1).copied().unwrap_or(0))),
                _ => return Err(ErrorTls::Protocolo("registro que no toca en el saludo")),
            }
        }
    }

    fn anotar(&mut self, tipo: u8, cuerpo: &[u8]) {
        let m = mensaje(tipo, cuerpo);
        self.dicho.extend_from_slice(&m);
    }

    fn oir_tipo(&mut self, tipo: u8) -> Result<Vec<u8>, ErrorTls> {
        let (t, c) = self.oir()?;
        if t != tipo {
            return Err(ErrorTls::Protocolo("mensaje fuera de orden"));
        }
        Ok(c)
    }

    /// El `CertificateVerify` del cliente.
    fn probar_identidad(
        &mut self,
        identidad: &Identidad,
        admite: &[u16],
        tls13: bool,
        firmado: &[u8],
        config: &Config<'_>,
    ) -> Result<(), ErrorTls> {
        let (id, firma) = identidad
            .firmar(admite, tls13, firmado, &azar_de_firma(config)?)
            .ok_or(ErrorTls::Protocolo("el servidor no admite ninguna firma de este certificado de cliente"))?;
        let mut c = id.to_be_bytes().to_vec();
        vector(&mut c, 2, &firma);
        self.decir(&mensaje(15, &c))
    }

    /// Un cambio de claves no puede partir un registro.
    fn limpio(&self) -> Result<(), ErrorTls> {
        if self.pendiente.is_empty() { Ok(()) } else { Err(ErrorTls::Protocolo("datos pegados a un cambio de claves")) }
    }
}

/// Lo que queda de un saludo de 1.3 para cambiar de claves después.
struct Secretos {
    suite: Suite,
    lectura: Vec<u8>,
    escritura: Vec<u8>,
}

/// Una conexión TLS ya establecida.
pub struct Conexion<T: Transporte> {
    canal: Canal<T>,
    secretos: Option<Secretos>,
    claro: Vec<u8>,
    entregado: usize,
    manejo: Vec<u8>,
    cerrada: bool,
    fallo: Option<ErrorTls>,
    exportador: Exportador,
    huella: [u8; 32],
}

impl<T: Transporte> Conexion<T> {
    /// Hace el saludo y comprueba el certificado para `config.nombre`.
    pub fn conectar(transporte: T, config: &Config<'_>) -> Result<Conexion<T>, ErrorTls> {
        Conexion::conectar_con(transporte, config, &Opciones::default())
    }

    /// Como `conectar`, con lo que digan las `opciones`. Con un
    /// `config.nombre` vacío no se le dice al servidor a quién se busca.
    pub fn conectar_con(transporte: T, config: &Config<'_>, opciones: &Opciones<'_>) -> Result<Conexion<T>, ErrorTls> {
        let clave = hkdf::extraer(Hash::Sha256, b"paquetes tls", &config.semilla);
        let sacar = |para: &[u8]| {
            hkdf::expandir(Hash::Sha256, &clave, para, 32).map_err(|_| ErrorTls::Protocolo("derivación de claves"))
        };
        let azar = sacar(b"azar")?;
        let sesion = sacar(b"sesion")?;
        let mut efimeras = Efimeras { x25519: [0; 32], p256: sacar(b"p256")? };
        efimeras.x25519.copy_from_slice(&sacar(b"x25519")?);

        let mut a = Apreton {
            canal: Canal::nuevo(transporte),
            pendiente: Vec::new(),
            dicho: Vec::new(),
            tolera_cambio: false,
            ignorados: 0,
        };
        let publica = efimeras.publica(X25519)?;
        a.decir(&saludo(config.nombre, &azar, &sesion, X25519, &publica, None, opciones.alpn))?;
        let mut cuerpo = a.oir_tipo(2)?;
        let mut grupo = X25519;
        let mut repetido = None;
        let hola = leer_hola(&cuerpo)?;
        if hola.azar == REPITA {
            let s = SUITES.iter().find(|s| s.id == hola.suite && s.tls13);
            let Some(&s) = s.filter(|_| hola.version == Some(0x0304) && hola.sesion == sesion) else {
                return Err(ErrorTls::Protocolo("petición de repetir el saludo inválida"));
            };
            grupo = match hola.grupo {
                Some(P256) => P256,
                // Solo manda una galleta: se repite con la misma clave.
                None if hola.galleta.is_some() => X25519,
                _ => return Err(ErrorTls::Protocolo("petición de repetir el saludo inválida")),
            };
            repetido = Some(s.id);
            let galleta = hola.galleta.map(<[u8]>::to_vec);
            // El primer saludo se sustituye por su resumen.
            let resumen = mensaje(254, &s.hash.resumir(&[&a.dicho]));
            a.dicho = resumen;
            a.anotar(2, &cuerpo);
            a.tolera_cambio = true;
            a.canal.enviar(CAMBIO, &[1])?;
            let publica = efimeras.publica(grupo)?;
            a.decir(&saludo(config.nombre, &azar, &sesion, grupo, &publica, galleta.as_deref(), opciones.alpn))?;
            cuerpo = a.oir_tipo(2)?;
        }
        a.anotar(2, &cuerpo);
        let hola = leer_hola(&cuerpo)?;
        let suite = SUITES
            .iter()
            .find(|s| s.id == hola.suite)
            .copied()
            .ok_or(ErrorTls::Protocolo("el servidor eligió un cifrado que no se ofreció"))?;
        if hola.azar == REPITA || repetido.is_some_and(|id| id != suite.id) {
            return Err(ErrorTls::Protocolo("saludo del servidor inválido"));
        }
        match hola.version {
            Some(0x0304) if suite.tls13 && hola.sesion == sesion => {
                if hola.grupo != Some(grupo) {
                    return Err(ErrorTls::Protocolo("el servidor contestó con otro grupo"));
                }
                let compartido = efimeras.acordar(grupo, hola.clave)?;
                Conexion::seguir_13(a, config, opciones, suite, &compartido, repetido.is_some())
            }
            None if !suite.tls13 && repetido.is_none() => {
                // La marca de que alguien bajó la versión por el camino.
                if hola.azar[24..31] == *b"DOWNGRD" && hola.azar[31] <= 1 {
                    return Err(ErrorTls::Protocolo("alguien forzó una versión vieja de TLS"));
                }
                let mut azares = azar.clone();
                azares.extend_from_slice(hola.azar);
                let extendido = hola.secreto_extendido;
                Conexion::seguir_12(a, config, opciones, suite, &efimeras, &azares, extendido)
            }
            _ => Err(ErrorTls::Protocolo("versión y cifrado que no casan")),
        }
    }

    fn seguir_13(
        mut a: Apreton<T>,
        config: &Config<'_>,
        opciones: &Opciones<'_>,
        suite: Suite,
        compartido: &[u8],
        cambio_enviado: bool,
    ) -> Result<Conexion<T>, ErrorTls> {
        let h = suite.hash;
        let ceros = vec![0u8; h.largo()];
        let temprano = h.hmac(&ceros, &[&ceros]);
        let saludo = h.hmac(&derivar(h, &temprano, b"derived", &[])?, &[compartido]);
        let del_cliente = derivar(h, &saludo, b"c hs traffic", &a.dicho)?;
        let del_servidor = derivar(h, &saludo, b"s hs traffic", &a.dicho)?;
        let maestro = h.hmac(&derivar(h, &saludo, b"derived", &[])?, &[&ceros]);
        a.limpio()?;
        a.canal.lectura = Some(Proteccion::de_secreto(&suite, &del_servidor)?);
        a.tolera_cambio = true;

        let extensiones = a.oir_tipo(8)?;
        a.anotar(8, &extensiones);
        let (mut tipo, mut cuerpo) = a.oir()?;
        let mut piden_certificado = None;
        if tipo == 13 {
            let mut l = Lector(&cuerpo);
            let contexto = l.vector(1)?.to_vec();
            let mut ext = Lector(l.vector(2)?);
            let mut admite = Vec::new();
            while !ext.0.is_empty() {
                let cual = ext.entero(2)?;
                let mut d = Lector(ext.vector(2)?);
                if cual == 13 {
                    admite = esquemas(Lector(d.vector(2)?))?;
                }
            }
            piden_certificado = Some((contexto, admite));
            a.anotar(tipo, &cuerpo);
            (tipo, cuerpo) = a.oir()?;
        }
        if tipo != 11 {
            return Err(ErrorTls::Protocolo("el servidor no mandó su certificado"));
        }
        a.anotar(11, &cuerpo);
        let (publica, huella) = aceptar_servidor(&cuerpo, true, config, opciones.confianza)?;

        let prueba = a.oir_tipo(15)?;
        let mut l = Lector(&prueba);
        let id = l.entero(2)?;
        let firma = l.vector(2)?;
        l.final_()?;
        let mut firmado = vec![0x20u8; 64];
        firmado.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        firmado.extend_from_slice(&h.resumir(&[&a.dicho]));
        let esquema = firma_tls(id, true, &publica).ok_or(ErrorTls::Protocolo("firma que no se ofreció"))?;
        if !publica.verificar(esquema, &firmado, firma) {
            return Err(ErrorTls::Autenticidad);
        }
        a.anotar(15, &prueba);

        let fin = a.oir_tipo(20)?;
        if !cripto::igual_constante(&fin, &terminado_13(h, &del_servidor, &a.dicho)?) {
            return Err(ErrorTls::Autenticidad);
        }
        a.anotar(20, &fin);
        a.limpio()?;
        let datos_cliente = derivar(h, &maestro, b"c ap traffic", &a.dicho)?;
        let datos_servidor = derivar(h, &maestro, b"s ap traffic", &a.dicho)?;
        let exportador =
            Exportador { hash: h, tls13: true, secreto: derivar(h, &maestro, b"exp master", &a.dicho)?, azares: Vec::new() };

        if !cambio_enviado {
            a.canal.enviar(CAMBIO, &[1])?;
        }
        a.canal.escritura = Some(Proteccion::de_secreto(&suite, &del_cliente)?);
        if let Some((contexto, admite)) = piden_certificado {
            let mut lista = Vec::new();
            for der in opciones.identidad.map_or(&[] as &[Vec<u8>], |i| &i.cadena[..]) {
                vector(&mut lista, 3, der);
                lista.extend_from_slice(&[0, 0]);
            }
            let mut c = Vec::new();
            vector(&mut c, 1, &contexto);
            vector(&mut c, 3, &lista);
            a.decir(&mensaje(11, &c))?;
            if let Some(i) = opciones.identidad {
                let mut firmado = vec![0x20u8; 64];
                firmado.extend_from_slice(b"TLS 1.3, client CertificateVerify\0");
                firmado.extend_from_slice(&h.resumir(&[&a.dicho]));
                a.probar_identidad(i, &admite, true, &firmado, config)?;
            }
        }
        let fin = mensaje(20, &terminado_13(h, &del_cliente, &a.dicho)?);
        a.decir(&fin)?;
        a.canal.escritura = Some(Proteccion::de_secreto(&suite, &datos_cliente)?);
        a.canal.lectura = Some(Proteccion::de_secreto(&suite, &datos_servidor)?);
        let secretos = Secretos { suite, lectura: datos_servidor, escritura: datos_cliente };
        Ok(Conexion::lista(a.canal, Some(secretos), exportador, huella))
    }

    fn seguir_12(
        mut a: Apreton<T>,
        config: &Config<'_>,
        opciones: &Opciones<'_>,
        suite: Suite,
        efimeras: &Efimeras,
        azares: &[u8],
        extendido: bool,
    ) -> Result<Conexion<T>, ErrorTls> {
        let h = suite.hash;
        let cuerpo = a.oir_tipo(11)?;
        a.anotar(11, &cuerpo);
        let (publica, huella) = aceptar_servidor(&cuerpo, false, config, opciones.confianza)?;
        let es_rsa = matches!(publica, ClavePublica::Rsa(_));
        if suite.ecdsa == es_rsa {
            return Err(ErrorTls::Protocolo("el certificado no es del tipo del cifrado elegido"));
        }

        let cuerpo = a.oir_tipo(12)?;
        a.anotar(12, &cuerpo);
        let mut l = Lector(&cuerpo);
        if l.entero(1)? != 3 {
            return Err(ErrorTls::Protocolo("curva sin nombre"));
        }
        let grupo = l.entero(2)? as u16;
        let otra = l.vector(1)?;
        let parametros = &cuerpo[..cuerpo.len() - l.0.len()];
        let id = l.entero(2)?;
        let firma = l.vector(2)?;
        l.final_()?;
        let mut firmado = azares.to_vec();
        firmado.extend_from_slice(parametros);
        let esquema = firma_tls(id, false, &publica).ok_or(ErrorTls::Protocolo("firma que no se ofreció"))?;
        if !publica.verificar(esquema, &firmado, firma) {
            return Err(ErrorTls::Autenticidad);
        }
        let previo = efimeras.acordar(grupo, otra)?;

        let (mut tipo, mut cuerpo) = a.oir()?;
        let mut piden_certificado = None;
        if tipo == 13 {
            let mut l = Lector(&cuerpo);
            l.vector(1)?;
            piden_certificado = Some(esquemas(Lector(l.vector(2)?))?);
            a.anotar(tipo, &cuerpo);
            (tipo, cuerpo) = a.oir()?;
        }
        if tipo != 14 || !cuerpo.is_empty() {
            return Err(ErrorTls::Protocolo("mensaje fuera de orden"));
        }
        a.anotar(14, &cuerpo);
        a.limpio()?;

        if piden_certificado.is_some() {
            let mut lista = Vec::new();
            for der in opciones.identidad.map_or(&[] as &[Vec<u8>], |i| &i.cadena[..]) {
                vector(&mut lista, 3, der);
            }
            let mut c = Vec::new();
            vector(&mut c, 3, &lista);
            a.decir(&mensaje(11, &c))?;
        }
        let mut c = Vec::new();
        vector(&mut c, 1, &efimeras.publica(grupo)?);
        a.decir(&mensaje(16, &c))?;
        let (azar_cliente, azar_servidor) = azares.split_at(32);
        let maestro = if extendido {
            prf(h, &previo, b"extended master secret", &h.resumir(&[&a.dicho]), 48)
        } else {
            prf(h, &previo, b"master secret", azares, 48)
        };
        if let (Some(admite), Some(i)) = (&piden_certificado, opciones.identidad) {
            let dicho = a.dicho.clone();
            a.probar_identidad(i, admite, false, &dicho, config)?;
        }
        let n = suite.largo_clave();
        let fijo = if suite.chacha { 12 } else { 4 };
        let semilla = [azar_servidor, azar_cliente].concat();
        let bloque = prf(h, &maestro, b"key expansion", &semilla, 2 * (n + fijo));
        let (claves, ivs) = bloque.split_at(2 * n);
        a.canal.enviar(CAMBIO, &[1])?;
        a.canal.escritura = Some(Proteccion::nueva(&suite, &claves[..n], &ivs[..fijo])?);
        let fin = prf(h, &maestro, b"client finished", &h.resumir(&[&a.dicho]), 12);
        a.decir(&mensaje(20, &fin))?;

        match a.canal.recibir()? {
            (CAMBIO, d) if d == [1] => {}
            (ALERTA, d) => return Err(ErrorTls::Alerta(d.get(1).copied().unwrap_or(0))),
            _ => return Err(ErrorTls::Protocolo("se esperaba el cambio de cifrado")),
        }
        a.canal.lectura = Some(Proteccion::nueva(&suite, &claves[n..], &ivs[fijo..])?);
        let fin = a.oir_tipo(20)?;
        if !cripto::igual_constante(&fin, &prf(h, &maestro, b"server finished", &h.resumir(&[&a.dicho]), 12)) {
            return Err(ErrorTls::Autenticidad);
        }
        a.limpio()?;
        let exportador = Exportador { hash: h, tls13: false, secreto: maestro, azares: azares.to_vec() };
        Ok(Conexion::lista(a.canal, None, exportador, huella))
    }

    fn lista(canal: Canal<T>, secretos: Option<Secretos>, exportador: Exportador, huella: [u8; 32]) -> Conexion<T> {
        Conexion {
            canal,
            secretos,
            claro: Vec::new(),
            entregado: 0,
            manejo: Vec::new(),
            cerrada: false,
            fallo: None,
            exportador,
            huella,
        }
    }

    /// El SHA-256 del certificado del servidor.
    pub fn huella(&self) -> [u8; 32] {
        self.huella
    }

    /// Si la conexión es de TLS 1.3 (y no de 1.2).
    pub fn es_13(&self) -> bool {
        self.exportador.tls13
    }

    /// `largo` bytes de claves de esta sesión para otro protocolo (RFC 5705 y
    /// RFC 8446, 7.5). En 1.2 sin contexto, que es como lo usa EAP.
    pub fn exportar(&self, etiqueta: &[u8], contexto: &[u8], largo: usize) -> Result<Vec<u8>, ErrorTls> {
        let x = &self.exportador;
        if !x.tls13 {
            return Ok(prf(x.hash, &x.secreto, etiqueta, &x.azares, largo));
        }
        let de_etiqueta = derivar(x.hash, &x.secreto, etiqueta, &[])?;
        expandir_etiqueta(x.hash, &de_etiqueta, b"exporter", &x.hash.resumir(&[contexto]), largo)
    }

    /// Lo que falló, si algo falló.
    pub fn fallo(&self) -> Option<ErrorTls> {
        self.fallo
    }

    /// Los mensajes que pueden llegar después del saludo.
    fn despues(&mut self) -> Result<(), ErrorTls> {
        while let [tipo, a, b, c, ..] = self.manejo[..] {
            let largo = usize::from(a) << 16 | usize::from(b) << 8 | usize::from(c);
            if largo > MENSAJE_MAXIMO {
                return Err(ErrorTls::Protocolo("mensaje demasiado largo"));
            }
            if self.manejo.len() < 4 + largo {
                break;
            }
            let cuerpo: Vec<u8> = self.manejo.drain(..4 + largo).skip(4).collect();
            match (&mut self.secretos, tipo) {
                // Boletos para reanudar, que no se usan.
                (Some(_), 4) => {}
                (Some(s), 24) => {
                    if cuerpo.len() != 1 || cuerpo[0] > 1 || !self.manejo.is_empty() {
                        return Err(MAL);
                    }
                    let h = s.suite.hash;
                    s.lectura = expandir_etiqueta(h, &s.lectura, b"traffic upd", &[], h.largo())?;
                    self.canal.lectura = Some(Proteccion::de_secreto(&s.suite, &s.lectura)?);
                    if cuerpo[0] == 1 {
                        self.canal.enviar(MANEJO, &mensaje(24, &[0]))?;
                        s.escritura = expandir_etiqueta(h, &s.escritura, b"traffic upd", &[], h.largo())?;
                        self.canal.escritura = Some(Proteccion::de_secreto(&s.suite, &s.escritura)?);
                    }
                }
                // Pide renegociar: se le dice que no.
                (None, 0) => self.canal.enviar(ALERTA, &[1, 100])?,
                _ => return Err(ErrorTls::Protocolo("mensaje que no toca")),
            }
        }
        Ok(())
    }

    /// Lee registros hasta que haya datos o el servidor se despida.
    fn avanzar(&mut self) -> Result<(), ErrorTls> {
        for _ in 0..64 {
            match self.canal.recibir()? {
                (DATOS, d) if !d.is_empty() => {
                    if !self.manejo.is_empty() {
                        return Err(MAL);
                    }
                    self.claro = d;
                    self.entregado = 0;
                    return Ok(());
                }
                (DATOS, _) => {}
                (ALERTA, d) => match d.get(1) {
                    Some(0) => {
                        self.cerrada = true;
                        return Ok(());
                    }
                    Some(90) => {}
                    n => return Err(ErrorTls::Alerta(n.copied().unwrap_or(0))),
                },
                (MANEJO, d) => {
                    self.manejo.extend_from_slice(&d);
                    self.despues()?;
                }
                _ => return Err(ErrorTls::Protocolo("registro que no toca")),
            }
        }
        Err(ErrorTls::Protocolo("demasiados registros sin datos"))
    }

    /// Datos del servidor; `Ok(0)` cuando se despidió. Un corte sin despedida
    /// es `Cortado`.
    pub fn recibir(&mut self, destino: &mut [u8]) -> Result<usize, ErrorTls> {
        if destino.is_empty() {
            return Ok(0);
        }
        while self.entregado == self.claro.len() {
            if let Some(e) = self.fallo {
                return Err(e);
            }
            if self.cerrada {
                return Ok(0);
            }
            if let Err(e) = self.avanzar() {
                self.fallo = Some(e);
            }
        }
        let n = destino.len().min(self.claro.len() - self.entregado);
        destino[..n].copy_from_slice(&self.claro[self.entregado..self.entregado + n]);
        self.entregado += n;
        Ok(n)
    }

    pub fn mandar(&mut self, datos: &[u8]) -> Result<(), ErrorTls> {
        if let Some(e) = self.fallo {
            return Err(e);
        }
        self.canal.enviar(DATOS, datos).inspect_err(|&e| self.fallo = Some(e))
    }

    /// Avisa de que no se mandará más.
    pub fn cerrar(&mut self) -> Result<(), ErrorTls> {
        if let Some(e) = self.fallo {
            return Err(e);
        }
        self.canal.enviar(ALERTA, &[1, 0])
    }
}

impl<T: Transporte> Leer for Conexion<T> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        self.recibir(destino).map_err(|e| match e {
            ErrorTls::Transporte(c) => Error::Entrada(c),
            ErrorTls::Cortado => Error::Cortado,
            _ => Error::Datos("falló la conexión TLS"),
        })
    }
}

impl<T: Transporte> Transporte for Conexion<T> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64> {
        self.recibir(destino).map_err(|e| match e {
            ErrorTls::Transporte(c) => c,
            _ => FALLO_TLS,
        })
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64> {
        self.mandar(datos).map(|()| datos.len()).map_err(|e| match e {
            ErrorTls::Transporte(c) => c,
            _ => FALLO_TLS,
        })
    }
}
