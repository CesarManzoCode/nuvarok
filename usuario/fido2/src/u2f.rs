//! CTAP1 (U2F Raw Message Formats): registrar, autenticar y preguntar la
//! versión, en APDU de largo extendido sobre CTAPHID_MSG.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::{CTAPHID_MSG, LlaveFido, PLAZO_MS, PLAZO_TOQUE_MS, atestacion};

const REGISTRAR: u8 = 0x01;
const AUTENTICAR: u8 = 0x02;
const VERSION: u8 = 0x03;

/// P1 de autenticar.
const SOLO_MIRAR: u8 = 0x07;
const CON_TOQUE: u8 = 0x03;

const BIEN: u16 = 0x9000;
/// Falta el toque: se vuelve a pedir.
const FALTA_TOQUE: u16 = 0x6985;
const MANIJA_AJENA: u16 = 0x6a80;

pub struct Registro {
    /// Punto P-256 sin comprimir.
    pub publica: [u8; 65],
    pub manija: Vec<u8>,
    /// Certificado X.509 de atestación, en DER.
    pub certificado: Vec<u8>,
    pub firma: Vec<u8>,
}

pub struct Autenticacion {
    /// La llave vio a alguien tocarla.
    pub toque: bool,
    pub contador: u32,
    pub firma: Vec<u8>,
}

/// Manda una APDU y separa la palabra de estado.
fn apdu(llave: &dyn LlaveFido, ins: u8, p1: u8, datos: &[u8], plazo_ms: u32) -> Result<(Vec<u8>, u16), Fallo> {
    let largo = u16::try_from(datos.len()).map_err(|_| Fallo::nuevo(Causa::Lleno, "datos U2F demasiado largos"))?;
    let [a, b] = largo.to_be_bytes();
    let mut m = alloc::vec![0x00, ins, p1, 0x00, 0x00];
    if !datos.is_empty() {
        m.extend_from_slice(&[a, b]);
        m.extend_from_slice(datos);
    }
    // Le: hasta 65536.
    m.extend_from_slice(&[0, 0]);
    let mut r = llave.intercambiar(CTAPHID_MSG, &m, plazo_ms)?;
    let n = r.len().checked_sub(2).ok_or_else(|| Fallo::protocolo("respuesta U2F sin estado"))?;
    let estado = u16::from_be_bytes([r[n], r[n + 1]]);
    r.truncate(n);
    Ok((r, estado))
}

fn rechazo(estado: u16) -> Fallo {
    Fallo::nuevo(Causa::Rechazado, format!("la llave contestó {:#06x} a U2F", estado))
}

/// Repite mientras falte el toque, hasta `PLAZO_TOQUE_MS`.
fn con_toque(llave: &dyn LlaveFido, ins: u8, p1: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
    let limite = biblioteca::tiempo::Instante::ahora() + biblioteca::tiempo::Duracion::desde_ms(u64::from(PLAZO_TOQUE_MS));
    loop {
        let (r, estado) = apdu(llave, ins, p1, datos, PLAZO_MS)?;
        match estado {
            BIEN => return Ok(r),
            FALTA_TOQUE if !limite.vencido() => controlador::espera::pausa_ms(100),
            FALTA_TOQUE => return Err(Fallo::plazo("que alguien toque la llave")),
            e => return Err(rechazo(e)),
        }
    }
}

pub fn version(llave: &dyn LlaveFido) -> Result<String, Fallo> {
    let (r, estado) = apdu(llave, VERSION, 0, &[], PLAZO_MS)?;
    if estado != BIEN {
        return Err(rechazo(estado));
    }
    Ok(String::from_utf8_lossy(&r).into_owned())
}

/// `desafio` y `aplicacion` son resúmenes SHA-256. La firma de atestación se
/// comprueba aquí.
pub fn registrar(llave: &dyn LlaveFido, desafio: &[u8; 32], aplicacion: &[u8; 32]) -> Result<Registro, Fallo> {
    let mut datos = desafio.to_vec();
    datos.extend_from_slice(aplicacion);
    let r = con_toque(llave, REGISTRAR, CON_TOQUE, &datos)?;
    let roto = || Fallo::protocolo("el registro U2F está mal formado");
    let (&marca, resto) = r.split_first().ok_or_else(roto)?;
    let (publica, resto) = resto.split_first_chunk::<65>().ok_or_else(roto)?;
    let (&largo, resto) = resto.split_first().ok_or_else(roto)?;
    let (manija, resto) = resto.split_at_checked(usize::from(largo)).ok_or_else(roto)?;
    // El certificado termina donde dice su propio largo DER.
    let n = atestacion::largo_der(resto).ok_or_else(roto)?;
    let (certificado, firma) = resto.split_at_checked(n).ok_or_else(roto)?;
    if marca != 0x05 {
        return Err(roto());
    }
    let registro = Registro { publica: *publica, manija: manija.to_vec(), certificado: certificado.to_vec(), firma: firma.to_vec() };
    let mut firmado = alloc::vec![0x00];
    firmado.extend_from_slice(aplicacion);
    firmado.extend_from_slice(desafio);
    firmado.extend_from_slice(manija);
    firmado.extend_from_slice(publica);
    atestacion::verificar_con_certificado(&registro.certificado, &firmado, &registro.firma)?;
    Ok(registro)
}

fn cuerpo(desafio: &[u8; 32], aplicacion: &[u8; 32], manija: &[u8]) -> Result<Vec<u8>, Fallo> {
    let largo = u8::try_from(manija.len()).map_err(|_| Fallo::nuevo(Causa::Argumento, "la manija U2F pasa de 255 bytes"))?;
    let mut datos = desafio.to_vec();
    datos.extend_from_slice(aplicacion);
    datos.push(largo);
    datos.extend_from_slice(manija);
    Ok(datos)
}

/// Si la manija es de esta llave para esta aplicación, sin pedir toque.
pub fn conoce(llave: &dyn LlaveFido, aplicacion: &[u8; 32], manija: &[u8]) -> Result<bool, Fallo> {
    let (_, estado) = apdu(llave, AUTENTICAR, SOLO_MIRAR, &cuerpo(&[0; 32], aplicacion, manija)?, PLAZO_MS)?;
    match estado {
        // «Falta el toque» dice que la reconoce.
        FALTA_TOQUE => Ok(true),
        MANIJA_AJENA => Ok(false),
        e => Err(rechazo(e)),
    }
}

/// Autentica y comprueba la firma con la clave pública del registro.
pub fn autenticar(
    llave: &dyn LlaveFido,
    desafio: &[u8; 32],
    aplicacion: &[u8; 32],
    manija: &[u8],
    publica: &[u8; 65],
) -> Result<Autenticacion, Fallo> {
    let r = con_toque(llave, AUTENTICAR, CON_TOQUE, &cuerpo(desafio, aplicacion, manija)?)?;
    let Some((&[presencia, a, b, c, d], firma)) = r.split_first_chunk::<5>() else {
        return Err(Fallo::protocolo("la autenticación U2F es corta"));
    };
    let mut firmado = aplicacion.to_vec();
    firmado.extend_from_slice(&[presencia, a, b, c, d]);
    firmado.extend_from_slice(desafio);
    atestacion::verificar_es256(publica, &firmado, firma)?;
    Ok(Autenticacion { toque: presencia & 1 != 0, contador: u32::from_be_bytes([a, b, c, d]), firma: firma.to_vec() })
}
