//! Claves privadas de archivo, para ponerlas en una tarjeta: RSA y P-256, 384 y
//! 521, en PEM o DER (PKCS#8, PKCS#1 o SEC 1), sin cifrar.

use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::tlv;

const ENTERO: u32 = 0x02;
const BITS: u32 = 0x03;
const OCTETOS: u32 = 0x04;
const OID: u32 = 0x06;
const SECUENCIA: u32 = 0x30;

/// `rsaEncryption` e `id-ecPublicKey`.
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

/// Las curvas que se admiten, con lo que mide su escalar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curva {
    P256,
    P384,
    P521,
}

impl Curva {
    pub fn oid(self) -> &'static [u8] {
        match self {
            Curva::P256 => &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07],
            Curva::P384 => &[0x2b, 0x81, 0x04, 0x00, 0x22],
            Curva::P521 => &[0x2b, 0x81, 0x04, 0x00, 0x23],
        }
    }

    pub fn largo(self) -> usize {
        match self {
            Curva::P256 => 32,
            Curva::P384 => 48,
            Curva::P521 => 66,
        }
    }

    fn de_oid(oid: &[u8]) -> Option<Curva> {
        [Curva::P256, Curva::P384, Curva::P521].into_iter().find(|c| c.oid() == oid)
    }
}

/// Los enteros van sin ceros por delante.
pub enum ClavePrivada {
    Rsa {
        n: Vec<u8>,
        e: Vec<u8>,
        p: Vec<u8>,
        q: Vec<u8>,
        /// `q⁻¹ mod p`.
        u: Vec<u8>,
        dp: Vec<u8>,
        dq: Vec<u8>,
    },
    Ec {
        curva: Curva,
        escalar: Vec<u8>,
        /// El punto sin comprimir.
        publico: Vec<u8>,
    },
}

impl Drop for ClavePrivada {
    fn drop(&mut self) {
        match self {
            ClavePrivada::Rsa { p, q, u, dp, dq, .. } => [p, q, u, dp, dq].into_iter().for_each(|v| cripto::borrar(v)),
            ClavePrivada::Ec { escalar, .. } => cripto::borrar(escalar),
        }
    }
}

fn mal() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "no es una clave privada RSA o EC sin cifrar")
}

/// El siguiente objeto, que ha de tener esa etiqueta.
fn tomar<'a>(b: &mut &'a [u8], etiqueta: u32) -> Result<&'a [u8], Fallo> {
    let (t, v, resto) = tlv::siguiente(b).ok_or_else(mal)?;
    if t != etiqueta {
        return Err(mal());
    }
    *b = resto;
    Ok(v)
}

fn entero(b: &mut &[u8]) -> Result<Vec<u8>, Fallo> {
    let v = tomar(b, ENTERO)?;
    let ceros = v.iter().take_while(|&&x| x == 0).count();
    Ok(v[ceros..].to_vec())
}

/// El base64 (RFC 4648) de una armadura.
fn base64(texto: &[u8]) -> Result<Vec<u8>, Fallo> {
    let (mut salida, mut acumulado, mut bits) = (Vec::new(), 0u32, 0u32);
    for &c in texto {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return Err(mal()),
        };
        acumulado = (acumulado << 6 | u32::from(v)) & 0x00ff_ffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            salida.push((acumulado >> bits) as u8);
        }
    }
    Ok(salida)
}

/// De PEM (la primera clave que traiga) o de DER.
pub fn leer(archivo: &[u8]) -> Result<ClavePrivada, Fallo> {
    if archivo.first() == Some(&0x30) {
        return de_der(archivo);
    }
    let mut dentro: Option<Vec<u8>> = None;
    for linea in archivo.split(|&c| c == b'\n') {
        let linea = linea.trim_ascii();
        if linea.starts_with(b"-----BEGIN ") && linea.ends_with(b"PRIVATE KEY-----") {
            if linea.windows(9).any(|v| v == b"ENCRYPTED") {
                return Err(Fallo::no_soportado("una clave cifrada: hay que quitarle antes la contraseña"));
            }
            dentro = Some(Vec::new());
        } else if let Some(texto) = dentro.as_mut() {
            if linea.starts_with(b"-----END ") {
                let der = base64(texto);
                cripto::borrar(texto);
                let mut der = der?;
                let clave = de_der(&der);
                cripto::borrar(&mut der);
                return clave;
            }
            if linea.starts_with(b"Proc-Type:") {
                return Err(Fallo::no_soportado("una clave cifrada: hay que quitarle antes la contraseña"));
            }
            texto.extend_from_slice(linea);
        }
    }
    Err(mal())
}

fn de_der(der: &[u8]) -> Result<ClavePrivada, Fallo> {
    let mut resto = der;
    let mut s = tomar(&mut resto, SECUENCIA)?;
    let version = tomar(&mut s, ENTERO)?;
    match tlv::siguiente(s).ok_or_else(mal)?.0 {
        ENTERO => rsa(s),
        SECUENCIA if version == [0] => {
            let mut algoritmo = tomar(&mut s, SECUENCIA)?;
            let oid = tomar(&mut algoritmo, OID)?;
            let clave = tomar(&mut s, OCTETOS)?;
            if oid == OID_RSA {
                let mut c = clave;
                let mut c = tomar(&mut c, SECUENCIA)?;
                tomar(&mut c, ENTERO)?;
                rsa(c)
            } else if oid == OID_EC {
                let curva = Curva::de_oid(tomar(&mut algoritmo, OID)?).ok_or_else(|| Fallo::no_soportado("esa curva"))?;
                let mut c = clave;
                let mut c = tomar(&mut c, SECUENCIA)?;
                tomar(&mut c, ENTERO)?;
                ec(c, Some(curva))
            } else {
                Err(Fallo::no_soportado("una clave que no es RSA ni de curva P"))
            }
        }
        OCTETOS => ec(s, None),
        _ => Err(mal()),
    }
}

/// Lo que sigue a la versión en PKCS#1.
fn rsa(mut s: &[u8]) -> Result<ClavePrivada, Fallo> {
    let n = entero(&mut s)?;
    let e = entero(&mut s)?;
    entero(&mut s)?;
    let p = entero(&mut s)?;
    let q = entero(&mut s)?;
    let dp = entero(&mut s)?;
    let dq = entero(&mut s)?;
    let u = entero(&mut s)?;
    Ok(ClavePrivada::Rsa { n, e, p, q, u, dp, dq })
}

/// Lo que sigue a la versión en SEC 1.
fn ec(mut s: &[u8], curva: Option<Curva>) -> Result<ClavePrivada, Fallo> {
    let escalar = tomar(&mut s, OCTETOS)?;
    let mut curva = curva;
    let mut publico = Vec::new();
    while let Some((t, v, r)) = tlv::siguiente(s) {
        let mut v = v;
        match t {
            0xa0 => curva = Curva::de_oid(tomar(&mut v, OID)?).or(curva),
            // El primer byte del campo de bits son los que sobran.
            0xa1 => publico = tomar(&mut v, BITS)?.get(1..).unwrap_or_default().to_vec(),
            _ => {}
        }
        s = r;
    }
    let curva = curva.ok_or_else(|| Fallo::no_soportado("esa curva"))?;
    if escalar.len() > curva.largo() {
        return Err(mal());
    }
    if publico.len() != 1 + 2 * curva.largo() || publico.first() != Some(&4) {
        return Err(Fallo::no_soportado("una clave EC que no trae su punto público sin comprimir"));
    }
    let mut relleno = alloc::vec![0; curva.largo() - escalar.len()];
    relleno.extend_from_slice(escalar);
    Ok(ClavePrivada::Ec { curva, escalar: relleno, publico })
}
