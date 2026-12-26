//! Los certificados X.509 del registro de emparejamiento (RFC 5280), en DER,
//! y su envoltura PEM en base64 (RFC 4648 y 7468).

use alloc::string::String;
use alloc::vec::Vec;

use crate::rsa::Clave;

const SEQ: u8 = 0x30;
const OID: u8 = 0x06;
const BITS: u8 = 0x03;
const OCTETOS: u8 = 0x04;

/// 1.2.840.113549.1.1.11, sha256WithRSAEncryption, con parámetros NULL.
const FIRMA_SHA256_RSA: [u8; 13] = [0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b, 0x05, 0x00];
/// 1.2.840.113549.1.1.1, rsaEncryption, con parámetros NULL.
const CLAVE_RSA: [u8; 13] = [0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00];
/// 2.5.29.19, .15 y .14.
const RESTRICCIONES: [u8; 3] = [0x55, 0x1d, 0x13];
const USO: [u8; 3] = [0x55, 0x1d, 0x0f];
const ID_CLAVE: [u8; 3] = [0x55, 0x1d, 0x0e];

/// Un elemento DER: etiqueta, largo y contenido.
pub fn der(etiqueta: u8, c: &[u8]) -> Vec<u8> {
    let mut v = Vec::from([etiqueta]);
    match c.len() {
        n @ 0..=0x7f => v.push(n as u8),
        n @ 0x80..=0xff => v.extend([0x81, n as u8]),
        n => v.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    v.extend_from_slice(c);
    v
}

/// INTEGER positivo, de sus bytes en orden de red.
pub fn entero(b: &[u8]) -> Vec<u8> {
    let inicio = b.iter().position(|&x| x != 0).unwrap_or(b.len().saturating_sub(1));
    let b = b.get(inicio..).unwrap_or(&[]);
    let mut c = Vec::new();
    if b.first().is_some_and(|&x| x & 0x80 != 0) {
        c.push(0);
    }
    c.extend_from_slice(b);
    der(0x02, &c)
}

fn extension(oid: &[u8], critica: bool, valor: &[u8]) -> Vec<u8> {
    let mut c = der(OID, oid);
    if critica {
        c.extend([0x01, 0x01, 0xff]);
    }
    c.extend(der(OCTETOS, valor));
    der(SEQ, &c)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Para {
    Raiz,
    Equipo,
    Telefono,
}

/// Un certificado v3 de `publica` (un `RSAPublicKey` en DER) firmado por
/// `raiz`. Sin nombres y con validez fija: el equipo puede no tener hora.
pub fn certificado(para: Para, publica: &[u8], raiz: &Clave) -> Vec<u8> {
    let mut t = der(0xa0, &entero(&[2]));
    t.extend(entero(&[0]));
    t.extend(der(SEQ, &FIRMA_SHA256_RSA));
    // Emisor.
    t.extend(der(SEQ, &[]));
    let mut validez = der(0x17, b"200101000000Z");
    validez.extend(der(0x17, b"491231235959Z"));
    t.extend(der(SEQ, &validez));
    // Sujeto.
    t.extend(der(SEQ, &[]));
    let mut bits = Vec::from([0u8]);
    bits.extend_from_slice(publica);
    let mut clave = der(SEQ, &CLAVE_RSA);
    clave.extend(der(BITS, &bits));
    t.extend(der(SEQ, &clave));
    let ca: &[u8] = if para == Para::Raiz { &[0x30, 0x03, 0x01, 0x01, 0xff] } else { &[0x30, 0x00] };
    let mut ext = extension(&RESTRICCIONES, true, ca);
    if para != Para::Raiz {
        // digitalSignature y keyEncipherment.
        ext.extend(extension(&USO, true, &[0x03, 0x02, 0x05, 0xa0]));
    }
    if para == Para::Telefono {
        ext.extend(extension(&ID_CLAVE, false, &der(OCTETOS, &cripto::sha1(publica))));
    }
    t.extend(der(0xa3, &der(SEQ, &ext)));
    let tbs = der(SEQ, &t);
    let mut firma = Vec::from([0u8]);
    firma.extend(raiz.firmar_sha256(&tbs));
    let mut c = tbs;
    c.extend(der(SEQ, &FIRMA_SHA256_RSA));
    c.extend(der(BITS, &firma));
    der(SEQ, &c)
}

const ALFABETO: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(d: &[u8]) -> String {
    let mut s = String::new();
    for t in d.chunks(3) {
        let v = t.iter().enumerate().fold(0u32, |v, (i, &b)| v | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            s.push(if i <= t.len() { char::from(ALFABETO[(v >> (18 - 6 * i) & 63) as usize]) } else { '=' });
        }
    }
    s
}

/// Descifra base64 saltando lo que no es del alfabeto.
pub fn de_base64(t: &[u8]) -> Vec<u8> {
    let (mut v, mut bits, mut r) = (0u32, 0, Vec::new());
    for &c in t {
        let Some(i) = ALFABETO.iter().position(|&a| a == c) else { continue };
        v = v << 6 | i as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            r.push((v >> bits) as u8);
            v &= (1 << bits) - 1;
        }
    }
    r
}

pub fn pem(der: &[u8]) -> Vec<u8> {
    let mut s = String::from("-----BEGIN CERTIFICATE-----\n");
    let b = base64(der);
    let mut resto = b.as_str();
    while !resto.is_empty() {
        let (linea, sigue) = resto.split_at(resto.len().min(64));
        s.push_str(linea);
        s.push('\n');
        resto = sigue;
    }
    s.push_str("-----END CERTIFICATE-----\n");
    s.into_bytes()
}

/// El `RSAPublicKey` de la clave que manda el teléfono, en PEM.
pub fn publica_de_pem(pem: &[u8]) -> Option<Vec<u8>> {
    let texto = core::str::from_utf8(pem).ok()?;
    let cuerpo: String = texto.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = de_base64(cuerpo.as_bytes());
    let valida = der.first() == Some(&SEQ) && der.len() > 64;
    // Se admite solo la forma PKCS #1.
    (valida && texto.contains("BEGIN RSA PUBLIC KEY")).then_some(der)
}
