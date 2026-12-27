//! La identidad del cliente (su certificado y su clave) y con qué firma.

use alloc::vec;
use alloc::vec::Vec;

use cripto::ec::{self, Curva};
use cripto::hash::Hash;
use cripto::rsa;

use crate::base64;
use crate::x509::der::{self, Der};

const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];

/// Por qué no se pudo leer una identidad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorIdentidad {
    /// No hay ningún certificado.
    SinCertificado,
    /// No hay ninguna clave privada.
    SinClave,
    /// La clave está cifrada con una contraseña: hay que darla ya abierta.
    Cifrada,
    /// La clave no es RSA de 1024 a 8192 bits ni de las curvas P-256 o P-384.
    ClaveNoSoportada,
}

impl core::fmt::Display for ErrorIdentidad {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            ErrorIdentidad::SinCertificado => "no hay ningún certificado de cliente",
            ErrorIdentidad::SinClave => "no hay ninguna clave privada",
            ErrorIdentidad::Cifrada => "la clave privada está cifrada con una contraseña",
            ErrorIdentidad::ClaveNoSoportada => "la clave privada no es de un tipo que se sepa usar",
        })
    }
}

enum Clave {
    Rsa(rsa::Privada),
    Ec(Curva, Vec<u8>),
}

/// El certificado del cliente (el suyo primero, luego los intermedios) y su
/// clave privada.
pub struct Identidad {
    pub(super) cadena: Vec<Vec<u8>>,
    clave: Clave,
}

impl Drop for Clave {
    fn drop(&mut self) {
        if let Clave::Ec(_, k) = self {
            cripto::borrar(k);
        }
    }
}

/// `RSAPrivateKey` de PKCS#1.
fn rsa_pkcs1(datos: &[u8]) -> Option<Clave> {
    let mut s = Der(datos).secuencia()?;
    s.natural()?;
    let (n, e, d) = (s.natural()?, s.natural()?, s.natural()?);
    rsa::Privada::nueva(n, e, d).map(Clave::Rsa)
}

/// `ECPrivateKey` (RFC 5915). La curva puede venir de fuera.
fn ec_sec1(datos: &[u8], curva: Option<Curva>) -> Option<Clave> {
    let mut s = Der(datos).secuencia()?;
    s.natural()?;
    let k = s.esperar(der::OCTETOS)?;
    let dentro = s.opcional(0xa0)?.and_then(|p| Der(p).esperar(der::OID)).and_then(curva_de);
    let curva = dentro.or(curva)?;
    ec::publica(curva, k)?;
    Some(Clave::Ec(curva, k.to_vec()))
}

fn curva_de(oid: &[u8]) -> Option<Curva> {
    match oid {
        OID_P256 => Some(Curva::P256),
        OID_P384 => Some(Curva::P384),
        _ => None,
    }
}

/// `PrivateKeyInfo` de PKCS#8.
fn pkcs8(datos: &[u8]) -> Option<Clave> {
    let mut s = Der(datos).secuencia()?;
    s.natural()?;
    let mut alg = s.secuencia()?;
    let oid = alg.esperar(der::OID)?;
    let dentro = s.esperar(der::OCTETOS)?;
    match oid {
        OID_RSA => rsa_pkcs1(dentro),
        OID_EC => ec_sec1(dentro, alg.esperar(der::OID).and_then(curva_de)),
        _ => None,
    }
}

impl Identidad {
    /// De certificados en DER y una clave en DER (PKCS#8, PKCS#1 o SEC1).
    pub fn de_der(cadena: Vec<Vec<u8>>, clave: &[u8]) -> Result<Identidad, ErrorIdentidad> {
        if cadena.is_empty() {
            return Err(ErrorIdentidad::SinCertificado);
        }
        let clave = pkcs8(clave)
            .or_else(|| rsa_pkcs1(clave))
            .or_else(|| ec_sec1(clave, None))
            .ok_or(ErrorIdentidad::ClaveNoSoportada)?;
        Ok(Identidad { cadena, clave })
    }

    /// De texto PEM con los certificados y la clave, en cualquier orden.
    pub fn de_pem(pem: &[u8]) -> Result<Identidad, ErrorIdentidad> {
        let mut cadena = Vec::new();
        let mut clave: Option<Vec<u8>> = None;
        let mut dentro: Option<(Vec<u8>, Vec<u8>)> = None;
        for linea in pem.split(|&c| c == b'\n') {
            let linea = linea.trim_ascii();
            let titulo = |antes: &[u8]| {
                linea.strip_prefix(antes).and_then(|l| l.strip_suffix(b"-----")).map(<[u8]>::to_vec)
            };
            if let Some(t) = titulo(b"-----BEGIN ") {
                if t == b"ENCRYPTED PRIVATE KEY" {
                    return Err(ErrorIdentidad::Cifrada);
                }
                dentro = Some((t, Vec::new()));
            } else if titulo(b"-----END ").is_some() {
                let Some((t, mut b64)) = dentro.take() else { continue };
                let mut d = Vec::new();
                if base64::decodificar(&b64, &mut d).is_some() {
                    match &t[..] {
                        b"CERTIFICATE" => cadena.push(d),
                        b"PRIVATE KEY" | b"RSA PRIVATE KEY" | b"EC PRIVATE KEY" => clave = Some(d),
                        _ => {}
                    }
                }
                cripto::borrar(&mut b64);
            } else if let Some((_, b)) = &mut dentro {
                // Las claves viejas cifradas llevan cabeceras antes del texto.
                if linea.starts_with(b"Proc-Type:") {
                    return Err(ErrorIdentidad::Cifrada);
                }
                b.extend_from_slice(linea);
            }
        }
        if cadena.is_empty() {
            return Err(ErrorIdentidad::SinCertificado);
        }
        let mut clave = clave.ok_or(ErrorIdentidad::SinClave)?;
        let r = Identidad::de_der(cadena, &clave);
        cripto::borrar(&mut clave);
        r
    }

    /// Firma `mensaje` con el primero de los esquemas que admite el servidor
    /// (en su orden) y sirve para esta clave. `azar`: 96 bytes nuevos.
    pub(super) fn firmar(&self, admite: &[u16], tls13: bool, mensaje: &[u8], azar: &[u8]) -> Option<(u16, Vec<u8>)> {
        admite.iter().find_map(|&id| {
            let firma = match (&self.clave, id) {
                (Clave::Rsa(k), 0x0804 | 0x0805 | 0x0806) => {
                    let h = [Hash::Sha256, Hash::Sha384, Hash::Sha512][usize::from(id - 0x0804)];
                    k.firmar_pss(h, &h.resumir(&[mensaje]), azar.get(..h.largo())?)?
                }
                (Clave::Rsa(k), 0x0401 | 0x0501 | 0x0601) if !tls13 => {
                    let h = [Hash::Sha256, Hash::Sha384, Hash::Sha512][usize::from((id >> 8) - 4)];
                    k.firmar_pkcs1(h, &h.resumir(&[mensaje]))?
                }
                (Clave::Ec(curva, k), 0x0403 | 0x0503) => {
                    let h = if id == 0x0403 { Hash::Sha256 } else { Hash::Sha384 };
                    // En 1.3 el número dice también la curva.
                    if tls13 && (*curva == Curva::P256) != (id == 0x0403) {
                        return None;
                    }
                    let largo = if *curva == Curva::P256 { 64 } else { 96 };
                    let (r, s) = ec::firmar(*curva, k, &h.resumir(&[mensaje]), azar.get(..largo)?)?;
                    par_der(&r, &s)
                }
                _ => return None,
            };
            Some((id, firma))
        })
    }
}

/// `SEQUENCE { INTEGER r, INTEGER s }`: cabe siempre en largos de un byte.
fn par_der(r: &[u8], s: &[u8]) -> Vec<u8> {
    let mut dentro = Vec::with_capacity(104);
    for n in [r, s] {
        let ceros = n.iter().take_while(|&&b| b == 0).count().min(n.len().saturating_sub(1));
        let n = &n[ceros..];
        let signo = usize::from(n.first().is_some_and(|b| b & 0x80 != 0));
        dentro.push(der::ENTERO);
        dentro.push((n.len() + signo) as u8);
        dentro.extend(core::iter::repeat_n(0u8, signo));
        dentro.extend_from_slice(n);
    }
    let mut d = vec![der::SECUENCIA, dentro.len() as u8];
    d.append(&mut dentro);
    d
}
