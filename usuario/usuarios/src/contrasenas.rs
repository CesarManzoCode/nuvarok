//! Cómo se guarda una contraseña: solo su derivación lenta con sal, nunca la
//! contraseña ni nada con lo que se la pueda recuperar sin probar una por una.
//!
//! - **Algoritmo**: Argon2id (RFC 9106) con una sal aleatoria de 16 bytes por
//!   contraseña y una etiqueta de 32 bytes. Los parámetros por omisión son los
//!   mínimos que recomienda OWASP para Argon2id (19 MiB, 2 pasadas, 1 carril);
//!   se explican en I-037.
//! - **Texto guardado**: `argon2id$v=19$m=19456,t=2,p=1$<sal>$<etiqueta>`, con
//!   la sal y la etiqueta en hexadecimal. Los parámetros viajan con cada
//!   contraseña: se pueden subir más adelante sin romper las guardadas, y al
//!   entrar con una derivada con parámetros viejos el servicio la vuelve a
//!   derivar con los de ahora (`necesita_renovar`).
//! - **Comparación en tiempo constante**: se recorren siempre todos los bytes
//!   de las dos etiquetas, sin salir al primer byte distinto.
//!
//! La sal sale del generador aleatorio del núcleo (`azar_obtener`).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca::{Error, llamada};

use crate::argon2::{self, ErrorArgon2, Parametros, VERSION};

/// Bytes de la sal.
pub const BYTES_SAL: usize = 16;
/// Bytes de la etiqueta.
pub const BYTES_ETIQUETA: usize = 32;
/// Nombre del algoritmo en el texto guardado.
pub const ALGORITMO: &str = "argon2id";

/// Los parámetros por omisión: 19 MiB, 2 pasadas, 1 carril.
pub const PARAMETROS_PREDETERMINADOS: Parametros = Parametros { memoria_kib: 19_456, pasadas: 2, carriles: 1 };

/// Lo más que se acepta de un texto guardado (por si el archivo trajera algo
/// que pidiera una derivación imposible): 1 GiB, 64 pasadas, 16 carriles.
const MAXIMO_MEMORIA_KIB: u32 = 1 << 20;
const MAXIMO_PASADAS: u32 = 64;
const MAXIMO_CARRILES: u32 = 16;

/// Por qué una contraseña no se pudo derivar o su texto no se entiende.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorContrasena {
    /// El texto guardado no tiene la forma esperada; dice qué parte.
    Formato(&'static str),
    /// El texto guardado pide parámetros fuera de lo que se acepta.
    Parametros,
    /// Falló la derivación.
    Argon2(ErrorArgon2),
    /// El generador aleatorio no dio la sal.
    Azar(Error),
}

impl core::fmt::Display for ErrorContrasena {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorContrasena::Formato(que) => write!(f, "contraseña guardada con un formato que no se entiende: {}", que),
            ErrorContrasena::Parametros => f.write_str("contraseña guardada con parámetros de derivación fuera de lo aceptado"),
            ErrorContrasena::Argon2(e) => write!(f, "{}", e),
            ErrorContrasena::Azar(e) => write!(f, "no se pudo pedir la sal al generador aleatorio: {} ({:?})", e.nombre(), e),
        }
    }
}

impl From<ErrorArgon2> for ErrorContrasena {
    fn from(e: ErrorArgon2) -> Self {
        ErrorContrasena::Argon2(e)
    }
}

/// Un hash guardado, ya separado en sus partes.
struct Guardada {
    parametros: Parametros,
    sal: Vec<u8>,
    etiqueta: Vec<u8>,
}

/// Los bytes en hexadecimal minúscula.
pub fn a_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{:02x}", b);
    }
    s
}

/// Los bytes de un texto hexadecimal, o `None` si no lo es.
pub fn de_hex(texto: &str) -> Option<Vec<u8>> {
    let b = texto.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let digito = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut v = Vec::with_capacity(b.len() / 2);
    for par in b.chunks(2) {
        v.push(digito(par[0])? << 4 | digito(par[1])?);
    }
    Some(v)
}

/// Compara dos secuencias de bytes sin salir al primer byte distinto: lo que
/// se tarda no dice en qué posición difieren. El largo no es secreto.
pub fn iguales_en_tiempo_constante(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diferencia = 0u8;
    for i in 0..a.len() {
        diferencia |= a[i] ^ b[i];
    }
    core::hint::black_box(diferencia) == 0
}

/// Deriva `contrasena` con la sal y los parámetros dados y devuelve el texto
/// que se guarda. (Con sal conocida solo se usa en las pruebas.)
pub fn derivar_con_sal(contrasena: &[u8], sal: &[u8], p: &Parametros) -> Result<String, ErrorContrasena> {
    let etiqueta = argon2::argon2id(contrasena, sal, &[], &[], p, BYTES_ETIQUETA)?;
    Ok(alloc::format!(
        "{}$v={}$m={},t={},p={}${}${}",
        ALGORITMO,
        VERSION,
        p.memoria_kib,
        p.pasadas,
        p.carriles,
        a_hex(sal),
        a_hex(&etiqueta)
    ))
}

/// Deriva `contrasena` con una sal nueva y devuelve el texto que se guarda.
pub fn derivar(contrasena: &[u8], p: &Parametros) -> Result<String, ErrorContrasena> {
    let mut sal = [0u8; BYTES_SAL];
    llamada::azar_obtener(&mut sal).map_err(ErrorContrasena::Azar)?;
    derivar_con_sal(contrasena, &sal, p)
}

fn numero(texto: &str, nombre: &str) -> Option<u32> {
    texto.strip_prefix(nombre)?.strip_prefix('=')?.parse().ok()
}

fn separar(guardada: &str) -> Result<Guardada, ErrorContrasena> {
    let mut partes = guardada.split('$');
    if partes.next() != Some(ALGORITMO) {
        return Err(ErrorContrasena::Formato("no es argon2id"));
    }
    let version = partes.next().and_then(|v| numero(v, "v")).ok_or(ErrorContrasena::Formato("falta la versión"))?;
    if version != VERSION {
        return Err(ErrorContrasena::Formato("versión de Argon2 distinta de 19"));
    }
    let costos = partes.next().ok_or(ErrorContrasena::Formato("faltan los parámetros"))?;
    let mut c = costos.split(',');
    let memoria_kib = c.next().and_then(|v| numero(v, "m")).ok_or(ErrorContrasena::Formato("falta m"))?;
    let pasadas = c.next().and_then(|v| numero(v, "t")).ok_or(ErrorContrasena::Formato("falta t"))?;
    let carriles = c.next().and_then(|v| numero(v, "p")).ok_or(ErrorContrasena::Formato("falta p"))?;
    if c.next().is_some() {
        return Err(ErrorContrasena::Formato("sobran parámetros"));
    }
    let sal = partes.next().and_then(de_hex).ok_or(ErrorContrasena::Formato("la sal no es hexadecimal"))?;
    let etiqueta = partes.next().and_then(de_hex).ok_or(ErrorContrasena::Formato("la etiqueta no es hexadecimal"))?;
    if partes.next().is_some() {
        return Err(ErrorContrasena::Formato("sobra texto al final"));
    }
    if memoria_kib > MAXIMO_MEMORIA_KIB || pasadas > MAXIMO_PASADAS || carriles > MAXIMO_CARRILES {
        return Err(ErrorContrasena::Parametros);
    }
    if etiqueta.len() < 4 || etiqueta.len() > 1024 {
        return Err(ErrorContrasena::Formato("el largo de la etiqueta no es aceptable"));
    }
    Ok(Guardada { parametros: Parametros { memoria_kib, pasadas, carriles }, sal, etiqueta })
}

/// Si `contrasena` es la que está guardada en `guardada`. Un texto guardado
/// que no se entiende es un error, no un «no».
pub fn verificar(contrasena: &[u8], guardada: &str) -> Result<bool, ErrorContrasena> {
    let g = separar(guardada)?;
    let calculada = argon2::argon2id(contrasena, &g.sal, &[], &[], &g.parametros, g.etiqueta.len())?;
    Ok(iguales_en_tiempo_constante(&calculada, &g.etiqueta))
}

/// Si lo guardado se derivó con otros parámetros que `p` (conviene volver a
/// derivar la contraseña, ya conocida, con los de ahora).
pub fn necesita_renovar(guardada: &str, p: &Parametros) -> bool {
    match separar(guardada) {
        Ok(g) => g.parametros != *p || g.etiqueta.len() != BYTES_ETIQUETA,
        Err(_) => false,
    }
}

/// Gasta el mismo tiempo que una verificación de verdad, para que responder
/// «ese usuario no existe» no tarde menos que responder «contraseña
/// incorrecta» (y no sirva para descubrir qué usuarios hay).
pub fn gastar_el_tiempo_de_una_verificacion(contrasena: &[u8], p: &Parametros) {
    let sal = [0x5au8; BYTES_SAL];
    let r = argon2::argon2id(contrasena, &sal, &[], &[], p, BYTES_ETIQUETA);
    core::hint::black_box(&r);
}
