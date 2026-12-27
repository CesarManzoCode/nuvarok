//! La aplicación OpenPGP card 3.4: datos del titular, PIN, firmar, descifrar,
//! autenticar y las claves. La importación de claves privadas no está.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::piv::{self, Publica};
use crate::{
    AUTENTICAR_INTERNA, CAMBIAR_REFERENCIA, ESCRIBIR_DATO, GENERAR_PAR, LEER_DATO, PLAZO_GENERAR_MS, PLAZO_MS, REPONER_INTENTOS,
    Tarjeta, VERIFICAR, fallo_estado, intentos, tlv,
};

const AID: [u8; 6] = [0xd2, 0x76, 0x00, 0x01, 0x24, 0x01];
const OPERAR: u8 = 0x2a;
/// Firmar y descifrar pueden esperar a que se toque la tarjeta.
const PLAZO_TOQUE_MS: u32 = 30_000;

/// Qué contraseña, y para qué.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// PW1 para firmar.
    Firmar = 0x81,
    /// PW1 para lo demás.
    Usar = 0x82,
    /// PW3, la de administración.
    Administrar = 0x83,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clave {
    Firma,
    Descifrado,
    Autenticacion,
}

impl Clave {
    /// La plantilla de referencia de control.
    fn crt(self) -> [u8; 2] {
        match self {
            Clave::Firma => [0xb6, 0x00],
            Clave::Descifrado => [0xb8, 0x00],
            Clave::Autenticacion => [0xa4, 0x00],
        }
    }
}

/// Los objetos de datos.
pub mod dato {
    pub const URL: u16 = 0x5f50;
    pub const USUARIO: u16 = 0x005e;
    pub const TITULAR: u16 = 0x0065;
    pub const APLICACION: u16 = 0x006e;
    pub const SEGURIDAD: u16 = 0x007a;
}

#[derive(Clone, Debug, Default)]
pub struct Titular {
    pub nombre: String,
    pub idioma: String,
}

pub struct OpenPgp<'t, 'a> {
    tarjeta: &'t Tarjeta<'a>,
}

impl<'t, 'a> OpenPgp<'t, 'a> {
    pub fn abrir(tarjeta: &'t Tarjeta<'a>) -> Result<OpenPgp<'t, 'a>, Fallo> {
        tarjeta.seleccionar(&AID)?;
        Ok(OpenPgp { tarjeta })
    }

    pub fn leer(&self, objeto: u16) -> Result<Vec<u8>, Fallo> {
        let [p1, p2] = objeto.to_be_bytes();
        self.tarjeta.orden(0, LEER_DATO, p1, p2, &[], Some(0), PLAZO_MS)?.exigir("leer un dato OpenPGP")
    }

    pub fn escribir(&self, objeto: u16, datos: &[u8]) -> Result<(), Fallo> {
        let [p1, p2] = objeto.to_be_bytes();
        self.tarjeta.orden(0, ESCRIBIR_DATO, p1, p2, datos, None, PLAZO_MS)?.exigir("escribir un dato OpenPGP").map(drop)
    }

    /// El número de serie y el fabricante, tal como vienen en el AID completo.
    pub fn identificador(&self) -> Result<Vec<u8>, Fallo> {
        let a = self.leer(dato::APLICACION)?;
        // La respuesta puede venir con o sin su propia etiqueta.
        let dentro = tlv::buscar(&a, 0x6e).unwrap_or(&a);
        tlv::buscar(dentro, 0x4f).map(<[u8]>::to_vec).ok_or_else(|| Fallo::protocolo("la tarjeta no dice su identificador"))
    }

    pub fn titular(&self) -> Result<Titular, Fallo> {
        let t = self.leer(dato::TITULAR)?;
        let dentro = tlv::buscar(&t, 0x65).unwrap_or(&t);
        let texto = |e: u32| tlv::buscar(dentro, e).map(|v| String::from_utf8_lossy(v).into_owned()).unwrap_or_default();
        Ok(Titular { nombre: texto(0x5b), idioma: texto(0x5f2d) })
    }

    /// Cuántas firmas lleva hechas la clave de firma.
    pub fn firmas_hechas(&self) -> Result<u32, Fallo> {
        let s = self.leer(dato::SEGURIDAD)?;
        let dentro = tlv::buscar(&s, 0x7a).unwrap_or(&s);
        let n = tlv::buscar(dentro, 0x93).ok_or_else(|| Fallo::protocolo("la tarjeta no dice cuántas firmas lleva"))?;
        Ok(n.iter().take(4).fold(0, |v, &x| v << 8 | u32::from(x)))
    }

    /// Intentos que quedan; `None` si ya está verificada.
    pub fn intentos(&self, pin: Pin) -> Result<Option<u8>, Fallo> {
        let r = self.tarjeta.orden(0, VERIFICAR, 0, pin as u8, &[], None, PLAZO_MS)?;
        match r.estado {
            0x9000 => Ok(None),
            e => intentos(e).map(Some).ok_or_else(|| fallo_estado("consultar el PIN", e)),
        }
    }

    pub fn verificar(&self, pin: Pin, texto: &[u8]) -> Result<(), Fallo> {
        if texto.is_empty() || texto.len() > 127 {
            return Err(Fallo::nuevo(Causa::Argumento, "el PIN está vacío o es demasiado largo"));
        }
        self.tarjeta.orden(0, VERIFICAR, 0, pin as u8, texto, None, PLAZO_MS)?.exigir("verificar el PIN").map(drop)
    }

    /// Cambia PW1 (`Pin::Firmar`) o PW3 (`Pin::Administrar`).
    pub fn cambiar(&self, pin: Pin, actual: &[u8], nuevo: &[u8]) -> Result<(), Fallo> {
        if pin == Pin::Usar {
            return Err(Fallo::nuevo(Causa::Argumento, "PW1 se cambia con su referencia 81"));
        }
        let mut d = actual.to_vec();
        d.extend_from_slice(nuevo);
        self.tarjeta.orden(0, CAMBIAR_REFERENCIA, 0, pin as u8, &d, None, PLAZO_MS)?.exigir("cambiar el PIN").map(drop)
    }

    /// Pone un PW1 nuevo: con el código de reposición, o sin él si ya se
    /// verificó PW3.
    pub fn desbloquear(&self, codigo: Option<&[u8]>, nuevo: &[u8]) -> Result<(), Fallo> {
        let mut d = codigo.unwrap_or_default().to_vec();
        d.extend_from_slice(nuevo);
        let p1 = if codigo.is_some() { 0x00 } else { 0x02 };
        self.tarjeta.orden(0, REPONER_INTENTOS, p1, 0x81, &d, None, PLAZO_MS)?.exigir("desbloquear el PIN").map(drop)
    }

    /// Firma. En curvas, `datos` es el resumen; en RSA, el `DigestInfo`.
    pub fn firmar(&self, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.tarjeta.orden(0, OPERAR, 0x9e, 0x9a, datos, Some(0), PLAZO_TOQUE_MS)?.exigir("firmar")
    }

    /// Descifra con RSA: `cifrado` sin el byte indicador de relleno.
    pub fn descifrar_rsa(&self, cifrado: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut d = alloc::vec![0x00];
        d.extend_from_slice(cifrado);
        self.tarjeta.orden(0, OPERAR, 0x80, 0x86, &d, Some(0), PLAZO_TOQUE_MS)?.exigir("descifrar")
    }

    /// ECDH: el secreto compartido con el punto de la otra parte.
    pub fn acordar(&self, punto: &[u8]) -> Result<Vec<u8>, Fallo> {
        let d = tlv::objeto(0xa6, &tlv::objeto(0x7f49, &tlv::objeto(0x86, punto)));
        self.tarjeta.orden(0, OPERAR, 0x80, 0x86, &d, Some(0), PLAZO_TOQUE_MS)?.exigir("acordar la clave")
    }

    pub fn autenticar(&self, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.tarjeta.orden(0, AUTENTICAR_INTERNA, 0, 0, datos, Some(0), PLAZO_TOQUE_MS)?.exigir("autenticar")
    }

    fn par(&self, p1: u8, clave: Clave, plazo_ms: u32) -> Result<Publica, Fallo> {
        let r = self.tarjeta.orden(0, GENERAR_PAR, p1, 0, &clave.crt(), Some(0), plazo_ms)?.exigir("pedir la clave")?;
        piv::publica(&r).ok_or_else(|| Fallo::protocolo("la clave pública llegó mal formada"))
    }

    /// La clave pública de una de las tres.
    pub fn publica(&self, clave: Clave) -> Result<Publica, Fallo> {
        self.par(0x81, clave, PLAZO_MS)
    }

    /// Genera un par nuevo, reemplazando el que hubiera. Pide PW3 verificada.
    /// La huella y la fecha las escribe quien llama.
    pub fn generar(&self, clave: Clave) -> Result<Publica, Fallo> {
        self.par(0x80, clave, PLAZO_GENERAR_MS)
    }
}
