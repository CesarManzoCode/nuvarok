//! Comprobar lo que firma una llave: firmas ES256 en DER, la clave de un
//! certificado X.509 y las atestaciones `packed`, `fido-u2f` y `none`.
//!
//! Comprueba que la firma es de la clave que dice el certificado (o la
//! credencial). Que el certificado venga de un fabricante de confianza lo
//! decide quien llama.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use cripto::ec::{self, Curva};

use crate::cbor::Valor;
use crate::ctap2::{Credencial, DatosAutenticador};

/// Algoritmo COSE de ECDSA P-256 con SHA-256.
pub const ES256: i64 = -7;
/// Algoritmo COSE de ECDSA P-384 con SHA-384.
pub const ES384: i64 = -35;
/// Algoritmo COSE de Ed25519.
pub const EDDSA: i64 = -8;
/// Algoritmo COSE de RSA PKCS#1 con SHA-256.
pub const RS256: i64 = -257;

/// OID de «clave pública de curva elíptica» y de P-256 (RFC 5480).
const OID_EC: [u8; 9] = [0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: [u8; 10] = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

fn mala(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Protocolo, format!("atestación: {}", que))
}

/// El primer elemento DER de `b`: `(etiqueta, contenido, resto)`.
fn der(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&etiqueta, b) = b.split_first()?;
    let (&l, mut b) = b.split_first()?;
    let largo = if l < 0x80 {
        usize::from(l)
    } else {
        let n = usize::from(l & 0x7f);
        if n == 0 || n > 3 {
            return None;
        }
        let (bytes, r) = b.split_at_checked(n)?;
        b = r;
        bytes.iter().fold(0, |v, &x| v << 8 | usize::from(x))
    };
    let (contenido, resto) = b.split_at_checked(largo)?;
    Some((etiqueta, contenido, resto))
}

/// Cuántos bytes ocupa el primer elemento DER de `b`.
pub fn largo_der(b: &[u8]) -> Option<usize> {
    let (_, _, resto) = der(b)?;
    Some(b.len() - resto.len())
}

/// La clave P-256 sin comprimir de un certificado: la BIT STRING que sigue a
/// sus OID.
pub fn clave_del_certificado(c: &[u8]) -> Result<[u8; 65], Fallo> {
    let mut i = 0;
    while let Some(resto) = c.get(i..).filter(|r| r.len() >= OID_EC.len()) {
        if resto.starts_with(&OID_EC)
            && let Some(r) = resto.get(OID_EC.len()..).and_then(|r| r.strip_prefix(&OID_P256))
            // BIT STRING de 66 bytes sin bits de relleno.
            && let Some(r) = r.strip_prefix(&[0x03, 0x42, 0x00])
            && let Some(punto) = r.first_chunk::<65>()
        {
            return Ok(*punto);
        }
        i += 1;
    }
    Err(mala("el certificado no trae una clave P-256"))
}

/// Los dos enteros de una firma ECDSA en DER, a 32 bytes cada uno.
fn firma_cruda(f: &[u8]) -> Option<([u8; 32], [u8; 32])> {
    let (0x30, cuerpo, _) = der(f)? else { return None };
    let entero = |b: &[u8]| -> Option<([u8; 32], usize)> {
        let (0x02, v, resto) = der(b)? else { return None };
        let v = &v[v.iter().position(|&x| x != 0).unwrap_or(v.len())..];
        let mut s = [0u8; 32];
        s.get_mut(32usize.checked_sub(v.len())?..)?.copy_from_slice(v);
        Some((s, b.len() - resto.len()))
    };
    let (r, n) = entero(cuerpo)?;
    let (s, _) = entero(cuerpo.get(n..)?)?;
    Some((r, s))
}

pub fn verificar_es256(publica: &[u8; 65], mensaje: &[u8], firma: &[u8]) -> Result<(), Fallo> {
    let (r, s) = firma_cruda(firma).ok_or_else(|| mala("la firma no es DER"))?;
    if !ec::verificar(Curva::P256, publica, &cripto::sha256(mensaje), &r, &s) {
        return Err(mala("la firma no corresponde"));
    }
    Ok(())
}

pub fn verificar_con_certificado(certificado: &[u8], mensaje: &[u8], firma: &[u8]) -> Result<(), Fallo> {
    verificar_es256(&clave_del_certificado(certificado)?, mensaje, firma)
}

/// Comprueba la firma de una credencial (una clave COSE) sobre `mensaje`.
pub fn verificar_cose(clave: &Valor, mensaje: &[u8], firma: &[u8]) -> Result<(), Fallo> {
    let bytes = |k: i64| clave.clave(k).and_then(Valor::como_bytes).ok_or_else(|| mala("clave COSE incompleta"));
    match clave.clave(3).and_then(Valor::entero) {
        Some(ES256) => {
            let mut p = [4u8; 65];
            let (x, y) = (bytes(-2)?, bytes(-3)?);
            if x.len() != 32 || y.len() != 32 {
                return Err(mala("clave P-256 de mal tamaño"));
            }
            p[1..33].copy_from_slice(x);
            p[33..].copy_from_slice(y);
            verificar_es256(&p, mensaje, firma)
        }
        Some(EDDSA) => {
            if cripto::ed25519::verificar(bytes(-2)?, mensaje, firma) { Ok(()) } else { Err(mala("la firma no corresponde")) }
        }
        Some(RS256) => {
            let rsa = cripto::rsa::Publica::nueva(bytes(-1)?, bytes(-2)?).ok_or_else(|| mala("clave RSA inválida"))?;
            if rsa.verificar_pkcs1(cripto::Hash::Sha256, &cripto::sha256(mensaje), firma) {
                Ok(())
            } else {
                Err(mala("la firma no corresponde"))
            }
        }
        a => Err(Fallo::no_soportado(&format!("comprobar firmas del algoritmo COSE {:?}", a))),
    }
}

/// Qué atestigua una credencial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Atestado {
    /// La llave no firmó nada sobre sí misma.
    Ninguna,
    /// Firmada con la propia credencial: prueba que la clave privada existe.
    Propia,
    /// Firmada por el certificado, que se devuelve con su cadena.
    Certificado(Vec<Vec<u8>>),
}

/// Comprueba la atestación de una credencial recién hecha.
pub fn verificar(c: &Credencial, datos: &DatosAutenticador, resumen_cliente: &[u8; 32]) -> Result<Atestado, Fallo> {
    let cadena = || -> Vec<Vec<u8>> {
        c.atestacion
            .campo("x5c")
            .and_then(Valor::lista)
            .map(|l| l.iter().filter_map(Valor::como_bytes).map(<[u8]>::to_vec).collect())
            .unwrap_or_default()
    };
    let firma = || c.atestacion.campo("sig").and_then(Valor::como_bytes).ok_or_else(|| mala("sin firma"));
    let mut firmado = c.datos.clone();
    firmado.extend_from_slice(resumen_cliente);
    match c.formato.as_str() {
        "none" => Ok(Atestado::Ninguna),
        "packed" => {
            let x5c = cadena();
            match x5c.first() {
                Some(cert) => {
                    if c.atestacion.campo("alg").and_then(Valor::entero) != Some(ES256) {
                        return Err(Fallo::no_soportado("una atestación packed con certificado que no es ES256"));
                    }
                    verificar_con_certificado(cert, &firmado, firma()?)?;
                    Ok(Atestado::Certificado(x5c))
                }
                None => {
                    let clave = datos.clave.as_ref().ok_or_else(|| mala("sin clave de la credencial"))?;
                    verificar_cose(clave, &firmado, firma()?)?;
                    Ok(Atestado::Propia)
                }
            }
        }
        "fido-u2f" => {
            let clave = datos.clave.as_ref().ok_or_else(|| mala("sin clave de la credencial"))?;
            let (Some(x), Some(y)) =
                (clave.clave(-2).and_then(Valor::como_bytes), clave.clave(-3).and_then(Valor::como_bytes))
            else {
                return Err(mala("clave COSE incompleta"));
            };
            let x5c = cadena();
            let cert = x5c.first().ok_or_else(|| mala("sin certificado"))?;
            // Lo mismo que firmó el registro U2F.
            let mut u2f = alloc::vec![0x00];
            u2f.extend_from_slice(&datos.resumen_rp);
            u2f.extend_from_slice(resumen_cliente);
            u2f.extend_from_slice(&datos.id_credencial);
            u2f.push(0x04);
            u2f.extend_from_slice(x);
            u2f.extend_from_slice(y);
            verificar_con_certificado(cert, &u2f, firma()?)?;
            Ok(Atestado::Certificado(x5c))
        }
        otro => Err(Fallo::no_soportado(&format!("comprobar una atestación «{}»", otro))),
    }
}
