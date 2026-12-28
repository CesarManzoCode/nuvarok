//! La aplicación PIV (NIST SP 800-73-4): certificados y objetos, PIN y PUK,
//! firmar, acordar claves y generar pares, y la autenticación mutua de
//! administración (clave 9B, Triple DES o AES) que piden escribir y generar.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use cripto::aes::Aes;
use cripto::des;

use crate::{
    CAMBIAR_REFERENCIA, GENERAR_PAR, PLAZO_GENERAR_MS, PLAZO_MS, REPONER_INTENTOS, Tarjeta, VERIFICAR, fallo_estado, intentos, tlv,
};

/// El AID sin la versión.
const AID: [u8; 9] = [0xa0, 0x00, 0x00, 0x03, 0x08, 0x00, 0x00, 0x10, 0x00];

const LEER_DATO_IMPAR: u8 = 0xcb;
const ESCRIBIR_DATO_IMPAR: u8 = 0xdb;
const AUTENTICAR: u8 = 0x87;

const PIN: u8 = 0x80;
const PUK: u8 = 0x81;
/// La referencia de la clave de administración.
const ADMINISTRACION: u8 = 0x9b;

/// El algoritmo de la clave de administración (SP 800-78).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Administracion {
    TripleDes = 0x03,
    Aes128 = 0x08,
    Aes192 = 0x0a,
    Aes256 = 0x0c,
}

impl Administracion {
    /// Los que admite una clave de ese largo, el más probable primero.
    pub fn posibles(largo: usize) -> &'static [Administracion] {
        match largo {
            16 => &[Administracion::Aes128],
            24 => &[Administracion::Aes192, Administracion::TripleDes],
            32 => &[Administracion::Aes256],
            _ => &[],
        }
    }

    fn largo(self) -> usize {
        match self {
            Administracion::Aes128 => 16,
            Administracion::Aes192 | Administracion::TripleDes => 24,
            Administracion::Aes256 => 32,
        }
    }
}

enum Cifra {
    Des([u8; 24]),
    Aes(Aes),
}

impl Drop for Cifra {
    fn drop(&mut self) {
        if let Cifra::Des(clave) = self {
            cripto::borrar(clave);
        }
    }
}

impl Cifra {
    fn nueva(algoritmo: Administracion, clave: &[u8]) -> Result<Cifra, Fallo> {
        if clave.len() != algoritmo.largo() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la clave de administración mide {} bytes", algoritmo.largo())));
        }
        let mal = |e: cripto::ErrorCripto| Fallo::nuevo(Causa::Argumento, format!("clave de administración: {}", e));
        Ok(match algoritmo {
            Administracion::TripleDes => {
                Cifra::Des(clave.try_into().map_err(|_| Fallo::nuevo(Causa::Argumento, "la clave de Triple DES mide 24 bytes"))?)
            }
            _ => Cifra::Aes(Aes::nuevo(clave).map_err(mal)?),
        })
    }

    fn bloque(&self) -> usize {
        match self {
            Cifra::Des(_) => 8,
            Cifra::Aes(_) => 16,
        }
    }

    /// Un bloque en ECB; `datos` mide exactamente uno.
    fn operar(&self, datos: &[u8], descifrar: bool) -> Result<Vec<u8>, Fallo> {
        let mal = || Fallo::protocolo("la tarjeta mandó un bloque de mal tamaño");
        match self {
            Cifra::Des(clave) => {
                let b: &[u8; 8] = datos.try_into().map_err(|_| mal())?;
                Ok(if descifrar { des::descifrar_triple(clave, b) } else { des::cifrar_triple(clave, b) }.to_vec())
            }
            Cifra::Aes(c) => {
                let mut b: [u8; 16] = datos.try_into().map_err(|_| mal())?;
                if descifrar { c.descifrar_bloque(&mut b) } else { c.cifrar_bloque(&mut b) }
                Ok(b.to_vec())
            }
        }
    }
}

/// Para qué es cada clave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clave {
    Autenticacion = 0x9a,
    Firma = 0x9c,
    Cifrado = 0x9d,
    TarjetaSola = 0x9e,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algoritmo {
    Rsa2048 = 0x07,
    EccP256 = 0x11,
    EccP384 = 0x14,
}

/// Las etiquetas de los objetos de datos.
pub mod objeto {
    pub const CHUID: u32 = 0x5f_c102;
    pub const DESCUBRIMIENTO: u32 = 0x7e;
    pub const HISTORIAL_DE_CLAVES: u32 = 0x5f_c10c;
}

impl Clave {
    fn certificado(self) -> u32 {
        match self {
            Clave::Autenticacion => 0x5f_c105,
            Clave::Firma => 0x5f_c10a,
            Clave::Cifrado => 0x5f_c10b,
            Clave::TarjetaSola => 0x5f_c101,
        }
    }
}

/// La clave pública de un par generado.
pub enum Publica {
    Rsa { modulo: Vec<u8>, exponente: Vec<u8> },
    /// Punto sin comprimir.
    Ecc(Vec<u8>),
}

/// El PIN o el PUK rellenos con `FF` hasta 8 bytes.
fn rellenar(secreto: &[u8]) -> Result<[u8; 8], Fallo> {
    if secreto.is_empty() || secreto.len() > 8 || secreto.contains(&0xff) {
        return Err(Fallo::nuevo(Causa::Argumento, "el PIN de PIV tiene hasta 8 bytes"));
    }
    let mut r = [0xff; 8];
    r[..secreto.len()].copy_from_slice(secreto);
    Ok(r)
}

/// La lista de etiquetas `5C` de un objeto.
fn lista(objeto: u32) -> Vec<u8> {
    let t: Vec<u8> = objeto.to_be_bytes().iter().copied().skip_while(|&x| x == 0).collect();
    tlv::objeto(0x5c, &t)
}

pub struct Piv<'t, 'a> {
    tarjeta: &'t Tarjeta<'a>,
}

impl<'t, 'a> Piv<'t, 'a> {
    pub fn abrir(tarjeta: &'t Tarjeta<'a>) -> Result<Piv<'t, 'a>, Fallo> {
        tarjeta.seleccionar(&AID)?;
        Ok(Piv { tarjeta })
    }

    /// El contenido de un objeto de datos.
    pub fn leer(&self, objeto: u32) -> Result<Vec<u8>, Fallo> {
        let r = self.tarjeta.orden(0, LEER_DATO_IMPAR, 0x3f, 0xff, &lista(objeto), Some(0), PLAZO_MS)?;
        let datos = r.exigir("leer un objeto PIV")?;
        // Descubrimiento viene con su etiqueta; los demás, dentro de `53`.
        let t = if objeto == objeto::DESCUBRIMIENTO { 0x7e } else { 0x53 };
        tlv::buscar(&datos, t).map(<[u8]>::to_vec).ok_or_else(|| Fallo::protocolo(format!("el objeto PIV {:06x} está mal formado", objeto)))
    }

    /// Autenticación mutua con la clave de administración: la tarjeta prueba
    /// que la tiene y quien llama también. Después se puede escribir y generar.
    pub fn administrar(&self, algoritmo: Administracion, clave: &[u8]) -> Result<(), Fallo> {
        let cifra = Cifra::nueva(algoritmo, clave)?;
        let general = |dentro: &[u8], que: &str| -> Result<Vec<u8>, Fallo> {
            let c = tlv::objeto(0x7c, dentro);
            let r = self.tarjeta.orden(0, AUTENTICAR, algoritmo as u8, ADMINISTRACION, &c, Some(0), PLAZO_MS)?.exigir(que)?;
            tlv::buscar(&r, 0x7c).map(<[u8]>::to_vec).ok_or_else(|| Fallo::protocolo("la tarjeta no siguió la autenticación"))
        };
        // La tarjeta manda un testigo cifrado (`80` vacío lo pide).
        let r = general(&tlv::objeto(0x80, &[]), "pedir el testigo")?;
        let testigo = tlv::buscar(&r, 0x80).ok_or_else(|| Fallo::protocolo("la tarjeta no mandó el testigo"))?;
        let claro = cifra.operar(testigo, true)?;
        // Se le devuelve descifrado, con un reto para ella.
        let mut reto = alloc::vec![0; cifra.bloque()];
        biblioteca::llamada::azar_obtener(&mut reto).map_err(|e| Fallo::sistema("pedir bytes al azar", e))?;
        let mut dentro = tlv::objeto(0x80, &claro);
        dentro.extend_from_slice(&tlv::objeto(0x81, &reto));
        dentro.extend_from_slice(&tlv::objeto(0x82, &[]));
        let r = general(&dentro, "autenticar la administración")?;
        let respuesta = tlv::buscar(&r, 0x82).ok_or_else(|| Fallo::protocolo("la tarjeta no contestó el reto"))?;
        if !cripto::igual_constante(respuesta, &cifra.operar(&reto, false)?) {
            return Err(Fallo::protocolo("la tarjeta no tiene la clave de administración"));
        }
        Ok(())
    }

    /// Pone el certificado (DER) de una clave. Pide antes la administración.
    pub fn escribir_certificado(&self, clave: Clave, der: &[u8]) -> Result<(), Fallo> {
        let mut o = tlv::objeto(0x70, der);
        // Sin comprimir, y el objeto de redundancia vacío.
        o.extend_from_slice(&tlv::objeto(0x71, &[0]));
        o.extend_from_slice(&tlv::objeto(0xfe, &[]));
        self.escribir(clave.certificado(), &o)
    }

    /// Reemplaza un objeto. Pide antes la autenticación de administración.
    pub fn escribir(&self, objeto: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut c = lista(objeto);
        c.extend_from_slice(&tlv::objeto(0x53, datos));
        self.tarjeta.orden(0, ESCRIBIR_DATO_IMPAR, 0x3f, 0xff, &c, None, PLAZO_MS)?.exigir("escribir un objeto PIV").map(drop)
    }

    /// El certificado de una clave, en DER. Uno comprimido con gzip no se abre.
    pub fn certificado(&self, clave: Clave) -> Result<Vec<u8>, Fallo> {
        let o = self.leer(clave.certificado())?;
        if tlv::buscar(&o, 0x71).and_then(|i| i.first()).is_some_and(|i| i & 1 != 0) {
            return Err(Fallo::no_soportado("un certificado PIV comprimido"));
        }
        tlv::buscar(&o, 0x70).map(<[u8]>::to_vec).ok_or_else(|| Fallo::protocolo("el objeto no trae certificado"))
    }

    /// Intentos de PIN que quedan; `None` si ya está verificado.
    pub fn intentos(&self) -> Result<Option<u8>, Fallo> {
        let r = self.tarjeta.orden(0, VERIFICAR, 0, PIN, &[], None, PLAZO_MS)?;
        match r.estado {
            0x9000 => Ok(None),
            e => intentos(e).map(Some).ok_or_else(|| fallo_estado("consultar el PIN", e)),
        }
    }

    pub fn verificar(&self, pin: &[u8]) -> Result<(), Fallo> {
        let p = rellenar(pin)?;
        self.tarjeta.orden(0, VERIFICAR, 0, PIN, &p, None, PLAZO_MS)?.exigir("verificar el PIN").map(drop)
    }

    fn cambiar_referencia(&self, cual: u8, actual: &[u8], nuevo: &[u8]) -> Result<(), Fallo> {
        let mut d = rellenar(actual)?.to_vec();
        d.extend_from_slice(&rellenar(nuevo)?);
        self.tarjeta.orden(0, CAMBIAR_REFERENCIA, 0, cual, &d, None, PLAZO_MS)?.exigir("cambiar la referencia").map(drop)
    }

    pub fn cambiar_pin(&self, actual: &[u8], nuevo: &[u8]) -> Result<(), Fallo> {
        self.cambiar_referencia(PIN, actual, nuevo)
    }

    pub fn cambiar_puk(&self, actual: &[u8], nuevo: &[u8]) -> Result<(), Fallo> {
        self.cambiar_referencia(PUK, actual, nuevo)
    }

    /// Con el PUK, pone un PIN nuevo y repone sus intentos.
    pub fn desbloquear(&self, puk: &[u8], nuevo: &[u8]) -> Result<(), Fallo> {
        let mut d = rellenar(puk)?.to_vec();
        d.extend_from_slice(&rellenar(nuevo)?);
        self.tarjeta.orden(0, REPONER_INTENTOS, 0, PIN, &d, None, PLAZO_MS)?.exigir("desbloquear el PIN").map(drop)
    }

    fn autenticar(&self, clave: Clave, algoritmo: Algoritmo, etiqueta: u32, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        // Se pide la respuesta (`82` vacío) y se da el dato.
        let mut dentro = tlv::objeto(0x82, &[]);
        dentro.extend_from_slice(&tlv::objeto(etiqueta, datos));
        let c = tlv::objeto(0x7c, &dentro);
        let r = self.tarjeta.orden(0, AUTENTICAR, algoritmo as u8, clave as u8, &c, Some(0), PLAZO_MS)?;
        let r = r.exigir("usar la clave")?;
        tlv::buscar(&r, 0x7c)
            .and_then(|p| tlv::buscar(p, 0x82))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Fallo::protocolo("la tarjeta no mandó el resultado"))
    }

    /// Firma. En ECC `datos` es el resumen; en RSA, el bloque ya relleno del
    /// tamaño de la clave (el relleno lo pone quien llama).
    pub fn firmar(&self, clave: Clave, algoritmo: Algoritmo, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.autenticar(clave, algoritmo, 0x81, datos)
    }

    /// Descifra con la clave RSA: devuelve el bloque sin quitar su relleno.
    pub fn descifrar_rsa(&self, cifrado: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.autenticar(Clave::Cifrado, Algoritmo::Rsa2048, 0x81, cifrado)
    }

    /// ECDH con la clave de cifrado y el punto de la otra parte.
    pub fn acordar(&self, algoritmo: Algoritmo, punto: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.autenticar(Clave::Cifrado, algoritmo, 0x85, punto)
    }

    /// Genera un par nuevo en la tarjeta, reemplazando el que hubiera. Pide
    /// antes la autenticación de administración.
    pub fn generar(&self, clave: Clave, algoritmo: Algoritmo) -> Result<Publica, Fallo> {
        let c = tlv::objeto(0xac, &tlv::objeto(0x80, &[algoritmo as u8]));
        let r = self.tarjeta.orden(0, GENERAR_PAR, 0, clave as u8, &c, Some(0), PLAZO_GENERAR_MS)?.exigir("generar el par")?;
        publica(&r).ok_or_else(|| Fallo::protocolo("la clave pública llegó mal formada"))
    }
}

/// La plantilla `7F49` de una clave pública.
pub(crate) fn publica(r: &[u8]) -> Option<Publica> {
    let p = tlv::buscar(r, 0x7f49)?;
    if let Some(punto) = tlv::buscar(p, 0x86) {
        return Some(Publica::Ecc(punto.to_vec()));
    }
    Some(Publica::Rsa { modulo: tlv::buscar(p, 0x81)?.to_vec(), exponente: tlv::buscar(p, 0x82)?.to_vec() })
}
