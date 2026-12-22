//! Cifrado de disco: un aparato de bloques cifrado encima de otro aparato de bloques.
//! Declaración: `docs/declaraciones/cifrado.md`.
//!
//! El formato en disco es LUKS2 (especificación pública que usan varios
//! sistemas), y los volúmenes LUKS1 se abren.
//!
//! - `reconocer`, `formatear` y `abrir`: lo que se le puede hacer a un aparato.
//! - `Cifrado`: el volumen abierto; es un aparato de bloques que solo alcanza
//!   la zona de datos, con las operaciones sobre las claves.
//! - `luks2`: la cabecera doble con sus sumas y su JSON (`json`).
//! - `luks1`: la cabecera antigua.
//! - `ranura`: de una frase a la clave del volumen (derivación, división
//!   antiforense `af` y comprobación).
//! - `sectores`: el cifrado por sectores (XTS y los CBC de volúmenes viejos).

#![no_std]

extern crate alloc;

mod af;
mod base64;
mod json;
mod luks1;
mod luks2;
mod ranura;
mod sectores;
mod volumen;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use comun::bloques::{AparatoBloques, ErrorBloques};
use cripto::argon2::{ErrorArgon2, Parametros};
use cripto::{Algoritmo, ErrorCripto};

pub use ranura::Kdf;
pub use volumen::{Cifrado, abrir};

/// Por qué falló una operación de cifrado de disco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorCifrado {
    /// Falló el aparato de debajo.
    Bloques(ErrorBloques),
    /// El aparato no tiene una cabecera LUKS.
    NoEsLuks,
    /// Hay una cabecera LUKS y está mal; el texto dice qué.
    Cabecera(String),
    /// El volumen usa algo que aquí no está.
    NoSoportado(String),
    /// Ninguna ranura se abre con esa clave.
    ClaveIncorrecta,
    /// El aparato no alcanza para la cabecera y al menos un sector de datos.
    AparatoChico { necesarios: u64, hay: u64 },
    /// No queda ranura de clave o sitio para su material.
    SinRanuras,
    /// No hay una ranura con ese número.
    NoHayRanura(u32),
    /// Quitar la única clave dejaría el volumen sin forma de abrirse.
    UltimaClave,
    SoloLectura,
    /// Las opciones pedidas no se pueden cumplir.
    Opciones(String),
    /// La derivación de la clave no pudo hacerse.
    Argon2(ErrorArgon2),
    Cripto(ErrorCripto),
    /// El núcleo no dio bytes al azar.
    Azar(biblioteca::Error),
}

impl fmt::Display for ErrorCifrado {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorCifrado::Bloques(e) => write!(f, "el aparato de debajo falló: {:?}", e),
            ErrorCifrado::NoEsLuks => f.write_str("no hay una cabecera LUKS"),
            ErrorCifrado::Cabecera(t) => write!(f, "cabecera LUKS inválida: {}", t),
            ErrorCifrado::NoSoportado(t) => write!(f, "no soportado: {}", t),
            ErrorCifrado::ClaveIncorrecta => f.write_str("clave incorrecta: ninguna ranura se abre con ella"),
            ErrorCifrado::AparatoChico { necesarios, hay } => {
                write!(f, "el aparato tiene {} bytes y hacen falta {}", hay, necesarios)
            }
            ErrorCifrado::SinRanuras => f.write_str("no queda ranura de clave libre o sitio para su material"),
            ErrorCifrado::NoHayRanura(n) => write!(f, "no hay ranura de clave {}", n),
            ErrorCifrado::UltimaClave => f.write_str("es la única clave: quitarla dejaría el volumen sin forma de abrirse"),
            ErrorCifrado::SoloLectura => f.write_str("el volumen está abierto solo para leer"),
            ErrorCifrado::Opciones(t) => write!(f, "opciones inválidas: {}", t),
            ErrorCifrado::Argon2(e) => write!(f, "{}", e),
            ErrorCifrado::Cripto(e) => write!(f, "{}", e),
            ErrorCifrado::Azar(e) => write!(f, "el núcleo no dio bytes al azar: {:?} ({})", e, e.nombre()),
        }
    }
}

impl From<ErrorBloques> for ErrorCifrado {
    fn from(e: ErrorBloques) -> ErrorCifrado {
        ErrorCifrado::Bloques(e)
    }
}

impl From<ErrorCripto> for ErrorCifrado {
    fn from(e: ErrorCripto) -> ErrorCifrado {
        ErrorCifrado::Cripto(e)
    }
}

/// Una de las dos copias de una cabecera LUKS2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copia {
    Primera,
    Segunda,
}

/// Una ranura de clave ocupada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranura {
    pub numero: u32,
    pub kdf: Kdf,
}

/// Lo que se sabe de un volumen sin su clave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// 1 o 2.
    pub version: u16,
    pub uuid: String,
    /// Vacía en LUKS1.
    pub etiqueta: String,
    /// Por ejemplo `aes-xts-plain64`.
    pub cifrado: String,
    /// Bits de la clave del volumen (512 para AES-256 en XTS).
    pub bits_clave: usize,
    pub tamano_sector: usize,
    /// Byte del aparato donde empiezan los datos.
    pub inicio_datos: u64,
    pub bytes_datos: u64,
    pub ranuras: Vec<Ranura>,
    /// Número de secuencia de la cabecera (0 en LUKS1).
    pub secuencia: u64,
    /// La copia de la cabecera que está dañada o atrasada, si alguna.
    pub copia_danada: Option<Copia>,
}

/// Con qué se formatea un volumen. `Opciones::default()` es lo que se usa en
/// un disco de verdad.
#[derive(Clone, Debug)]
pub struct Opciones {
    /// Bytes del sector cifrado; 0 toma el bloque del aparato.
    pub sector: u32,
    /// Costos de Argon2id, que deriva la clave de la ranura a partir de la frase.
    pub memoria_kib: u32,
    pub pasadas: u32,
    pub carriles: u32,
    /// Distinto de 0: la ranura usa PBKDF2-SHA-256 con estas iteraciones en
    /// vez de Argon2id.
    pub iteraciones_pbkdf2: u32,
    /// Bytes de la clave del volumen: 32 (AES-128) o 64 (AES-256).
    pub largo_clave: usize,
    pub etiqueta: String,
    /// Iteraciones de PBKDF2 del resumen de la clave del volumen.
    pub iteraciones_resumen: u32,
    /// Byte donde empiezan los datos, desde el principio del aparato: antes van
    /// la cabecera y las ranuras.
    pub desplazamiento_datos: u64,
}

impl Default for Opciones {
    fn default() -> Opciones {
        Opciones {
            sector: 0,
            memoria_kib: 256 * 1024,
            pasadas: 4,
            carriles: 4,
            iteraciones_pbkdf2: 0,
            largo_clave: 64,
            etiqueta: String::new(),
            iteraciones_resumen: 200_000,
            desplazamiento_datos: 16 << 20,
        }
    }
}

impl Opciones {
    /// La derivación que piden estas opciones.
    pub fn kdf(&self) -> Kdf {
        if self.iteraciones_pbkdf2 != 0 {
            Kdf::Pbkdf2 { alg: Algoritmo::Sha256, iteraciones: self.iteraciones_pbkdf2 }
        } else {
            Kdf::Argon2id(Parametros { memoria_kib: self.memoria_kib, pasadas: self.pasadas, carriles: self.carriles })
        }
    }
}

/// Bytes que se guardan secretos: se borran al soltarlos.
pub(crate) struct Secreto(pub(crate) Vec<u8>);

impl Secreto {
    pub(crate) fn cero(largo: usize) -> Secreto {
        Secreto(vec![0u8; largo])
    }

    pub(crate) fn azar(largo: usize) -> Result<Secreto, ErrorCifrado> {
        let mut s = Secreto::cero(largo);
        azar(&mut s.0)?;
        Ok(s)
    }
}

impl Drop for Secreto {
    fn drop(&mut self) {
        cripto::borrar(&mut self.0);
    }
}

pub(crate) fn azar(destino: &mut [u8]) -> Result<(), ErrorCifrado> {
    // El núcleo entrega de a poco: se pide en tramos.
    for tramo in destino.chunks_mut(256) {
        biblioteca::llamada::azar_obtener(tramo).map_err(ErrorCifrado::Azar)?;
    }
    Ok(())
}

pub(crate) fn bytes_de<A: AparatoBloques + ?Sized>(ap: &A) -> u64 {
    ap.cantidad_bloques().saturating_mul(ap.tamano_bloque() as u64)
}

/// Comprueba que el rango está en el aparato y da el primer bloque que toca, los
/// bytes de los bloques enteros que lo cubren y dónde cae dentro de ellos.
fn cubrir<A: AparatoBloques + ?Sized>(ap: &A, desde: u64, largo: usize) -> Result<(u64, usize, usize), ErrorCifrado> {
    let tam = ap.tamano_bloque() as u64;
    let fin = desde.checked_add(largo as u64).filter(|f| *f <= bytes_de(ap));
    let Some(fin) = fin else {
        return Err(ErrorCifrado::Cabecera(format!(
            "{} bytes desde el byte {} caen fuera del aparato de {} bytes",
            largo,
            desde,
            bytes_de(ap)
        )));
    };
    let primero = desde / tam;
    let cubierto = (fin.div_ceil(tam) - primero) * tam;
    Ok((primero, cubierto as usize, (desde - primero * tam) as usize))
}

/// Lee bytes sueltos de un aparato de bloques.
pub(crate) fn leer_bytes<A: AparatoBloques + ?Sized>(ap: &mut A, desde: u64, destino: &mut [u8]) -> Result<(), ErrorCifrado> {
    if destino.is_empty() {
        return Ok(());
    }
    let (primero, cubierto, dentro) = cubrir(ap, desde, destino.len())?;
    let mut b = Secreto::cero(cubierto);
    ap.leer(primero, &mut b.0)?;
    destino.copy_from_slice(&b.0[dentro..dentro + destino.len()]);
    Ok(())
}

/// Escribe bytes sueltos, conservando lo demás de los bloques que toca.
pub(crate) fn escribir_bytes<A: AparatoBloques + ?Sized>(ap: &mut A, desde: u64, origen: &[u8]) -> Result<(), ErrorCifrado> {
    if origen.is_empty() {
        return Ok(());
    }
    let (primero, cubierto, dentro) = cubrir(ap, desde, origen.len())?;
    let mut b = Secreto::cero(cubierto);
    if dentro != 0 || cubierto != origen.len() {
        ap.leer(primero, &mut b.0)?;
    }
    b.0[dentro..dentro + origen.len()].copy_from_slice(origen);
    ap.escribir(primero, &b.0)?;
    Ok(())
}

/// Un texto terminado en cero de un campo de ancho fijo.
pub(crate) fn campo_texto(campo: &[u8]) -> String {
    let n = campo.iter().position(|b| *b == 0).unwrap_or(campo.len());
    String::from_utf8_lossy(&campo[..n]).into_owned()
}

pub(crate) fn algoritmo(nombre: &str) -> Result<Algoritmo, ErrorCifrado> {
    Algoritmo::desde_nombre(nombre).ok_or_else(|| ErrorCifrado::NoSoportado(format!("el resumen «{}»", nombre)))
}

/// Qué volumen LUKS hay en el aparato; `None` si no hay ninguno. No escribe.
pub fn reconocer(ap: &mut dyn AparatoBloques) -> Result<Option<Info>, ErrorCifrado> {
    if bytes_de(ap) < 4096 {
        return Ok(None);
    }
    match volumen::Cabecera::leer(ap) {
        Ok(c) => Ok(Some(c.info(bytes_de(ap))?)),
        Err(ErrorCifrado::NoEsLuks) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Crea un volumen LUKS2 vacío que se abre con `clave`. Borra todo lo que
/// había antes de la zona de datos.
pub fn formatear(ap: &mut dyn AparatoBloques, clave: &[u8], opciones: &Opciones) -> Result<(), ErrorCifrado> {
    luks2::formatear(ap, clave, opciones)
}
