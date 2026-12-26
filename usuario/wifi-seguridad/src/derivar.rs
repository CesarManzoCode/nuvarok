//! Las claves que salen de la PMK (IEEE 802.11, 12.7.1) y la forma del saludo de
//! cada método.

use alloc::vec::Vec;

use cripto::cmac;
use cripto::hash::Hash;
use cripto::md::hmac_md5;

use crate::{Akm, Cifrado, Mac, en_orden, primeros};

/// `PRF-n` con HMAC-SHA-1.
pub fn prf_sha1(clave: &[u8], etiqueta: &[u8], datos: &[u8], largo: usize) -> Vec<u8> {
    let mut r = Vec::with_capacity(largo + 20);
    let mut i = 0u8;
    while r.len() < largo {
        r.extend_from_slice(&Hash::Sha1.hmac(clave, &[etiqueta, &[0], datos, &[i]]));
        i = i.wrapping_add(1);
    }
    r.truncate(largo);
    r
}

/// `KDF-Hash-Length`, con el largo en bytes.
pub fn kdf(h: Hash, clave: &[u8], etiqueta: &[u8], contexto: &[u8], largo: usize) -> Vec<u8> {
    let bits = ((largo * 8) as u16).to_le_bytes();
    let mut r = Vec::with_capacity(largo + h.largo());
    let mut i = 1u16;
    while r.len() < largo {
        r.extend_from_slice(&h.hmac(clave, &[&i.to_le_bytes(), etiqueta, contexto, &bits]));
        i = i.wrapping_add(1);
    }
    r.truncate(largo);
    r
}

/// La PSK de una contraseña (de 8 a 63 caracteres) y el nombre de la red.
pub fn psk(contrasena: &[u8], ssid: &[u8]) -> Option<[u8; 32]> {
    if !(8..=63).contains(&contrasena.len()) || ssid.is_empty() || ssid.len() > 32 {
        return None;
    }
    let mut k = [0u8; 32];
    cripto::pbkdf2(cripto::Algoritmo::Sha1, contrasena, ssid, 4096, &mut k).ok()?;
    Some(k)
}

/// Con qué se firma una EAPOL-Key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firma {
    HmacMd5,
    HmacSha1,
    Cmac,
    /// HMAC cortado al largo del MIC.
    Hmac(Hash),
}

/// Lo que cambia de un método a otro en el saludo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forma {
    /// Con cuál resumen se deriva; `None` es la PRF de SHA-1.
    pub kdf: Option<Hash>,
    pub kck: usize,
    pub kek: usize,
    pub mic: usize,
    pub firma: Firma,
    /// La versión del descriptor que va en `Key Information`.
    pub version: u16,
}

impl Forma {
    /// Los AKM que siguen al grupo (OWE, SAE extendido) toman su resumen del
    /// largo de la PMK.
    pub fn de(akm: Akm, pareja: Cifrado, largo_pmk: usize) -> Forma {
        let corta = |kdf, firma, version| Forma { kdf, kck: 16, kek: 16, mic: 16, firma, version };
        let larga = Forma { kdf: Some(Hash::Sha384), kck: 24, kek: 32, mic: 24, firma: Firma::Hmac(Hash::Sha384), version: 0 };
        match akm {
            Akm::Dot1x | Akm::Psk | Akm::WpaDot1x | Akm::WpaPsk => {
                if pareja == Cifrado::Tkip {
                    corta(None, Firma::HmacMd5, 1)
                } else {
                    corta(None, Firma::HmacSha1, 2)
                }
            }
            Akm::FtDot1x | Akm::FtPsk | Akm::Dot1xSha256 | Akm::PskSha256 => corta(Some(Hash::Sha256), Firma::Cmac, 3),
            Akm::Sae | Akm::FtSae => corta(Some(Hash::Sha256), Firma::Cmac, 0),
            Akm::SuiteB192 | Akm::FtDot1xSha384 => larga,
            Akm::Owe | Akm::SaeExt | Akm::FtSaeExt if largo_pmk >= 48 => larga,
            Akm::Owe | Akm::SaeExt | Akm::FtSaeExt => corta(Some(Hash::Sha256), Firma::Hmac(Hash::Sha256), 0),
        }
    }

    pub fn firmar(&self, kck: &[u8], partes: &[&[u8]]) -> Vec<u8> {
        let mut m = match self.firma {
            Firma::HmacMd5 => hmac_md5(kck, partes).to_vec(),
            Firma::HmacSha1 => Hash::Sha1.hmac(kck, partes),
            // Una clave de otro largo no puede dar una firma que valga.
            Firma::Cmac => cmac::cmac(kck, partes).map(|m| m.to_vec()).unwrap_or_default(),
            Firma::Hmac(h) => h.hmac(kck, partes),
        };
        m.truncate(self.mic);
        m
    }
}

/// La clave de pareja: la que firma (KCK), la que envuelve (KEK) y la de los datos.
#[derive(Clone, PartialEq, Eq)]
pub struct Ptk {
    pub kck: Vec<u8>,
    pub kek: Vec<u8>,
    pub tk: Vec<u8>,
}

impl Drop for Ptk {
    fn drop(&mut self) {
        for k in [&mut self.kck, &mut self.kek, &mut self.tk] {
            cripto::borrar(k);
        }
    }
}

impl Ptk {
    pub(crate) fn partir(mut bytes: Vec<u8>, forma: &Forma) -> Ptk {
        let p = Ptk {
            kck: bytes[..forma.kck].to_vec(),
            kek: bytes[forma.kck..forma.kck + forma.kek].to_vec(),
            tk: bytes[forma.kck + forma.kek..].to_vec(),
        };
        cripto::borrar(&mut bytes);
        p
    }

    /// `punto` y `estacion` son las direcciones (las de los MLD si hay varios enlaces).
    pub fn derivar(forma: &Forma, pareja: Cifrado, pmk: &[u8], punto: &Mac, estacion: &Mac, anonce: &[u8; 32], snonce: &[u8; 32]) -> Ptk {
        let (a, b) = en_orden(punto, estacion);
        let (n, m) = en_orden(anonce, snonce);
        let contexto = [a, b, n, m].concat();
        let largo = forma.kck + forma.kek + pareja.largo_clave();
        let etiqueta = b"Pairwise key expansion";
        let bytes = match forma.kdf {
            None => prf_sha1(pmk, etiqueta, &contexto, largo),
            Some(h) => kdf(h, pmk, etiqueta, &contexto, largo),
        };
        Ptk::partir(bytes, forma)
    }
}

/// El nombre de la PMK para los métodos que lo calculan de ella. SAE y OWE dan el
/// suyo, los de FT usan el de la jerarquía, y el de 192 bits sale de la KCK.
pub fn pmkid(akm: Akm, pmk: &[u8], punto: &Mac, estacion: &Mac) -> Option<[u8; 16]> {
    let h = match akm {
        Akm::Dot1x | Akm::Psk => Hash::Sha1,
        Akm::Dot1xSha256 | Akm::PskSha256 => Hash::Sha256,
        _ => return None,
    };
    Some(primeros(&h.hmac(pmk, &[b"PMK Name", punto, estacion])))
}

/// El de la suite de 192 bits.
pub fn pmkid_192(kck: &[u8], punto: &Mac, estacion: &Mac) -> [u8; 16] {
    primeros(&Hash::Sha384.hmac(kck, &[b"PMK Name", punto, estacion]))
}

/// La PMK de una MSK de EAP, y la clave de la que sale la jerarquía de FT.
pub fn pmk_de_msk(akm: Akm, msk: &[u8]) -> Option<Vec<u8>> {
    let r = match akm {
        Akm::SuiteB192 | Akm::FtDot1xSha384 => msk.get(..48)?,
        Akm::FtDot1x => msk.get(32..64)?,
        _ => msk.get(..32)?,
    };
    Some(r.to_vec())
}
