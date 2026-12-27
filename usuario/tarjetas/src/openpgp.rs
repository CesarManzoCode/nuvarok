//! La aplicación OpenPGP card 3.4: datos del titular, PIN, firmar, descifrar,
//! autenticar, generar claves e importarlas (RSA y P-256, 384 y 521).

use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::claves::{ClavePrivada, Curva};
use crate::piv::{self, Publica};
use crate::{
    AUTENTICAR_INTERNA, CAMBIAR_REFERENCIA, ESCRIBIR_DATO, GENERAR_PAR, LEER_DATO, PLAZO_GENERAR_MS, PLAZO_MS, REPONER_INTENTOS,
    Tarjeta, VERIFICAR, fallo_estado, intentos, tlv,
};

const AID: [u8; 6] = [0xd2, 0x76, 0x00, 0x01, 0x24, 0x01];
const OPERAR: u8 = 0x2a;
/// PUT DATA con la lista de cabeceras extendida (ISO 7816-8).
const ESCRIBIR_DATO_IMPAR: u8 = 0xdb;
// Algoritmos de RFC 4880 y 6637.
const RSA: u8 = 0x01;
const ECDH: u8 = 0x12;
const ECDSA: u8 = 0x13;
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
    /// Los objetos de sus atributos, su huella y su fecha.
    fn objetos(self) -> (u16, u16, u16) {
        match self {
            Clave::Firma => (0x00c1, 0x00c7, 0x00ce),
            Clave::Descifrado => (0x00c2, 0x00c8, 0x00cf),
            Clave::Autenticacion => (0x00c3, 0x00c9, 0x00d0),
        }
    }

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

    /// Los atributos de algoritmo de una clave (`C1` a `C3`).
    pub fn atributos(&self, clave: Clave) -> Result<Vec<u8>, Fallo> {
        let a = self.leer(dato::APLICACION)?;
        let dentro = tlv::buscar(&a, 0x6e).unwrap_or(&a);
        let dentro = tlv::buscar(dentro, 0x73).unwrap_or(dentro);
        tlv::buscar(dentro, u32::from(clave.objetos().0))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Fallo::protocolo("la tarjeta no dice los atributos de la clave"))
    }

    /// Pone una clave privada en su sitio, reemplazando la que hubiera: ajusta
    /// los atributos, la manda y escribe su huella y su fecha de creación
    /// (segundos desde 1970). Pide PW3 verificada.
    pub fn importar(&self, clave: Clave, privada: &ClavePrivada, creada: u32) -> Result<(), Fallo> {
        let tenia = self.atributos(clave)?;
        let (quiere, plantilla, mut datos) = match privada {
            ClavePrivada::Rsa { n, e, p, q, u, dp, dq } => {
                // Se respetan el largo del exponente y el formato que declara.
                let previos = tenia.first() == Some(&RSA) && tenia.len() >= 6;
                let bits = n.len().saturating_mul(8) as u16;
                let bits_e = if previos { u16::from_be_bytes([tenia[3], tenia[4]]) } else { 32 };
                let formato = if previos { tenia[5] } else { 0 };
                let mut quiere = alloc::vec![RSA];
                quiere.extend_from_slice(&bits.to_be_bytes());
                quiere.extend_from_slice(&bits_e.to_be_bytes());
                quiere.push(formato);
                let medio = n.len() / 2;
                let largo_e = usize::from(bits_e).div_ceil(8);
                let mut partes: Vec<(u8, &[u8], usize)> = alloc::vec![(0x91, e, largo_e), (0x92, p, medio), (0x93, q, medio)];
                if formato & 0x02 != 0 {
                    partes.extend_from_slice(&[(0x94, u, medio), (0x95, dp, medio), (0x96, dq, medio)]);
                }
                if formato & 0x01 != 0 {
                    partes.push((0x97, n, n.len()));
                }
                let (mut plantilla, mut datos) = (Vec::new(), Vec::new());
                for (etiqueta, valor, largo) in partes {
                    let ceros = largo.checked_sub(valor.len()).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave no tiene la forma que pide la tarjeta"))?;
                    anotar(&mut plantilla, etiqueta, largo);
                    datos.resize(datos.len() + ceros, 0);
                    datos.extend_from_slice(valor);
                }
                (quiere, plantilla, datos)
            }
            ClavePrivada::Ec { curva, escalar, publico } => {
                let algoritmo = if clave == Clave::Descifrado { ECDH } else { ECDSA };
                let mut quiere = alloc::vec![algoritmo];
                quiere.extend_from_slice(curva.oid());
                // `FF` al final: quiere también el punto público.
                let con_publica = matches!(tenia.first(), Some(&ECDH | &ECDSA)) && tenia.last() == Some(&0xff);
                let (mut plantilla, mut datos) = (Vec::new(), escalar.clone());
                anotar(&mut plantilla, 0x92, escalar.len());
                if con_publica {
                    quiere.push(0xff);
                    anotar(&mut plantilla, 0x99, publico.len());
                    datos.extend_from_slice(publico);
                }
                (quiere, plantilla, datos)
            }
        };
        if quiere != tenia {
            self.escribir(clave.objetos().0, &quiere)?;
        }
        let mut lista = clave.crt().to_vec();
        lista.extend_from_slice(&tlv::objeto(0x7f48, &plantilla));
        lista.extend_from_slice(&tlv::objeto(0x5f48, &datos));
        let mut c = tlv::objeto(0x4d, &lista);
        cripto::borrar(&mut datos);
        cripto::borrar(&mut lista);
        let r = self.tarjeta.orden(0, ESCRIBIR_DATO_IMPAR, 0x3f, 0xff, &c, None, PLAZO_MS);
        cripto::borrar(&mut c);
        r?.exigir("importar la clave")?;
        self.escribir(clave.objetos().1, &huella(clave, privada, creada))?;
        self.escribir(clave.objetos().2, &creada.to_be_bytes())
    }

    /// Genera un par nuevo, reemplazando el que hubiera. Pide PW3 verificada.
    /// La huella y la fecha las escribe quien llama.
    pub fn generar(&self, clave: Clave) -> Result<Publica, Fallo> {
        self.par(0x80, clave, PLAZO_GENERAR_MS)
    }
}

/// Una entrada de la plantilla `7F48`: etiqueta y largo, sin valor.
fn anotar(plantilla: &mut Vec<u8>, etiqueta: u8, largo: usize) {
    plantilla.push(etiqueta);
    match largo {
        0..=0x7f => plantilla.push(largo as u8),
        0x80..=0xff => plantilla.extend_from_slice(&[0x81, largo as u8]),
        _ => {
            plantilla.push(0x82);
            plantilla.extend_from_slice(&(largo as u16).to_be_bytes());
        }
    }
}

/// Un entero de OpenPGP: cuántos bits y los bytes sin ceros por delante.
fn entero(s: &mut Vec<u8>, v: &[u8]) {
    let ceros = v.iter().take_while(|&&x| x == 0).count();
    let v = &v[ceros..];
    let bits = v.first().map_or(0, |&x| v.len() * 8 - x.leading_zeros() as usize);
    s.extend_from_slice(&(bits as u16).to_be_bytes());
    s.extend_from_slice(v);
}

/// La huella v4 (RFC 4880 §12.2) de la clave pública. En ECDH entran los
/// parámetros de derivación que recomienda RFC 6637 para cada curva.
pub fn huella(clave: Clave, privada: &ClavePrivada, creada: u32) -> [u8; 20] {
    let mut c = alloc::vec![4u8];
    c.extend_from_slice(&creada.to_be_bytes());
    match privada {
        ClavePrivada::Rsa { n, e, .. } => {
            c.push(RSA);
            entero(&mut c, n);
            entero(&mut c, e);
        }
        ClavePrivada::Ec { curva, publico, .. } => {
            let ecdh = clave == Clave::Descifrado;
            c.push(if ecdh { ECDH } else { ECDSA });
            c.push(curva.oid().len() as u8);
            c.extend_from_slice(curva.oid());
            entero(&mut c, publico);
            if ecdh {
                let (resumen, cifra) = match curva {
                    Curva::P256 => (8, 7),
                    Curva::P384 => (9, 8),
                    Curva::P521 => (10, 9),
                };
                c.extend_from_slice(&[3, 1, resumen, cifra]);
            }
        }
    }
    let mut todo = alloc::vec![0x99];
    todo.extend_from_slice(&(c.len() as u16).to_be_bytes());
    todo.extend_from_slice(&c);
    cripto::sha1(&todo)
}
