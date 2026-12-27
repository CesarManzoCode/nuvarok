//! 802.1X por el lado de quien se conecta: EAP (RFC 3748) con EAP-TLS (RFC 5216 y
//! 9190), EAP-TTLS (RFC 5281) y PEAP versión 0, y dentro del túnel MSCHAPv2,
//! PAP, GTC o MD5.
//!
//! El método con túnel corre en un hilo propio, escrito de corrido, y se detiene
//! cuando le faltan datos: `Par::recibir` le da lo que llegó y espera a que
//! vuelva a pedir. Solo se admiten métodos que dan claves: los demás dejarían la
//! red sin cifrar.

mod mschap;
mod tunel;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use paquetes::tls::{Confianza, Identidad};
use paquetes::x509::Raices;

use self::tunel::Tunel;

/// Los tipos de EAP.
pub(crate) mod tipo {
    pub const IDENTIDAD: u8 = 1;
    pub const AVISO: u8 = 2;
    pub const NO: u8 = 3;
    pub const MD5: u8 = 4;
    pub const GTC: u8 = 6;
    pub const TLS: u8 = 13;
    pub const TTLS: u8 = 21;
    pub const PEAP: u8 = 25;
    pub const MSCHAPV2: u8 = 26;
    pub const TLV: u8 = 33;
}

const PETICION: u8 = 1;
const RESPUESTA: u8 = 2;
const EXITO: u8 = 3;
const FRACASO: u8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Metodo {
    /// El que proponga la red de los que valen con esta credencial.
    #[default]
    Cualquiera,
    Tls,
    Ttls,
    Peap,
}

/// Con qué se prueba la identidad dentro del túnel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interno {
    #[default]
    Mschapv2,
    /// La contraseña tal cual, que ve el servidor.
    Pap,
    Gtc,
    Md5,
}

/// La credencial de una red de empresa.
pub struct Credencial {
    pub metodo: Metodo,
    pub interno: Interno,
    pub usuario: Vec<u8>,
    pub contrasena: Vec<u8>,
    /// La identidad que ve cualquiera, fuera del túnel; vacía: la verdadera.
    pub anonima: Vec<u8>,
    pub certificado: Option<Identidad>,
    pub raices: Raices,
    /// El nombre que tiene que llevar el certificado del servidor.
    pub servidor: String,
    pub confianza: Confianza,
}

impl Drop for Credencial {
    fn drop(&mut self) {
        cripto::borrar(&mut self.contrasena);
    }
}

/// Lo que resulta de un paquete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paso {
    Nada,
    /// Contestar este paquete EAP.
    Responder(Vec<u8>),
    /// Terminó bien. La MSK, de 64 bytes.
    Bien(Vec<u8>),
    Fallo(String),
}

/// Bits de las banderas de los métodos con TLS.
const LARGO: u8 = 0x80;
const MAS: u8 = 0x40;
const EMPIEZA: u8 = 0x20;
/// Bytes de TLS por paquete y lo más que se junta.
const TROZO: usize = 1300;
const MAXIMO: usize = 1 << 17;

/// Una conversación con el servidor a través del punto de acceso.
pub struct Par {
    con: Arc<Credencial>,
    metodo: Option<u8>,
    tunel: Option<Tunel>,
    entrada: Vec<u8>,
    salida: Vec<u8>,
    enviado: usize,
    /// La última respuesta, por si la petición se repite.
    ultima: Option<(u8, Vec<u8>)>,
}

fn paquete(codigo: u8, id: u8, datos: &[u8]) -> Vec<u8> {
    let mut p = vec![codigo, id];
    p.extend_from_slice(&((4 + datos.len()) as u16).to_be_bytes());
    p.extend_from_slice(datos);
    p
}

/// Los paquetes 802.1X que no son de claves: la envoltura de uno EAP y el que pide
/// empezar.
pub fn envolver(eap: &[u8]) -> Vec<u8> {
    let mut p = vec![2, 0];
    p.extend_from_slice(&(eap.len() as u16).to_be_bytes());
    p.extend_from_slice(eap);
    p
}

pub const EMPEZAR: [u8; 4] = [2, 1, 0, 0];

/// El paquete EAP de uno 802.1X, si lo es.
pub fn desenvolver(trama: &[u8]) -> Option<&[u8]> {
    match trama {
        [_, 0, a, b, resto @ ..] => resto.get(..usize::from(u16::from_be_bytes([*a, *b]))),
        _ => None,
    }
}

impl Par {
    pub fn nuevo(con: Arc<Credencial>) -> Par {
        Par { con, metodo: None, tunel: None, entrada: Vec::new(), salida: Vec::new(), enviado: 0, ultima: None }
    }

    /// El SHA-256 del certificado que presentó el servidor, para enseñarlo o fijarlo.
    pub fn huella(&self) -> Option<[u8; 32]> {
        self.tunel.as_ref()?.huella()
    }

    pub fn recibir(&mut self, eap: &[u8]) -> Paso {
        let &[codigo, id, a, b, ..] = eap else { return Paso::Nada };
        let Some(cuerpo) = eap.get(4..usize::from(u16::from_be_bytes([a, b]))) else { return Paso::Nada };
        match codigo {
            PETICION => {
                if let Some((ultimo, r)) = &self.ultima {
                    if *ultimo == id {
                        return Paso::Responder(r.clone());
                    }
                }
                match self.peticion(cuerpo) {
                    Ok(Some(datos)) => {
                        let r = paquete(RESPUESTA, id, &datos);
                        self.ultima = Some((id, r.clone()));
                        Paso::Responder(r)
                    }
                    Ok(None) => Paso::Nada,
                    Err(e) => Paso::Fallo(e),
                }
            }
            // Un éxito antes de que el método termine no lo mandó el servidor.
            EXITO => match self.tunel.as_ref().and_then(Tunel::fin) {
                Some(Ok(msk)) => Paso::Bien(msk),
                Some(Err(e)) => Paso::Fallo(e),
                None => Paso::Nada,
            },
            FRACASO => Paso::Fallo(match self.tunel.as_ref().and_then(Tunel::fin) {
                Some(Err(e)) => e,
                _ => String::from("la red rechazó la identidad (usuario, contraseña o certificado)"),
            }),
            _ => Paso::Nada,
        }
    }

    fn vale(&self, t: u8) -> bool {
        let cert = self.con.certificado.is_some();
        match self.con.metodo {
            Metodo::Cualquiera => (t == tipo::TLS && cert) || ((t == tipo::PEAP || t == tipo::TTLS) && !self.con.contrasena.is_empty()),
            Metodo::Tls => t == tipo::TLS,
            Metodo::Ttls => t == tipo::TTLS,
            Metodo::Peap => t == tipo::PEAP,
        }
    }

    /// Los datos de la respuesta (desde el tipo).
    fn peticion(&mut self, cuerpo: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let Some((&t, datos)) = cuerpo.split_first() else { return Ok(None) };
        match t {
            tipo::IDENTIDAD => {
                let quien = if self.con.anonima.is_empty() { &self.con.usuario } else { &self.con.anonima };
                // Pedirla de nuevo empieza todo de nuevo.
                self.tunel = None;
                self.metodo = None;
                Ok(Some([&[tipo::IDENTIDAD][..], quien].concat()))
            }
            tipo::AVISO => Ok(Some(vec![tipo::AVISO])),
            _ if self.metodo.is_some_and(|m| m != t) => Ok(None),
            _ if self.vale(t) => self.con_tls(t, datos).map(Some),
            _ => {
                let quiere: Vec<u8> = [tipo::TLS, tipo::PEAP, tipo::TTLS].into_iter().filter(|m| self.vale(*m)).collect();
                if quiere.is_empty() {
                    return Err(String::from("no hay contraseña ni certificado con que identificarse"));
                }
                Ok(Some([&[tipo::NO][..], &quiere].concat()))
            }
        }
    }

    fn con_tls(&mut self, t: u8, datos: &[u8]) -> Result<Vec<u8>, String> {
        let (&banderas, mut resto) = datos.split_first().ok_or("un paquete EAP llegó cortado")?;
        if banderas & EMPIEZA != 0 {
            self.metodo = Some(t);
            self.entrada.clear();
            self.salida.clear();
            self.enviado = 0;
            let tunel = Tunel::nuevo(self.con.clone(), t)?;
            self.salida = tunel.girar(&[]);
            self.tunel = Some(tunel);
            return self.trozo(t);
        }
        let tunel = self.tunel.as_ref().ok_or("la red siguió una conversación EAP que no empezó")?;
        if banderas & LARGO != 0 {
            resto = resto.get(4..).ok_or("un paquete EAP llegó cortado")?;
        }
        // Mientras quede algo por mandar, lo que llega solo acusa el trozo anterior.
        if self.enviado < self.salida.len() {
            return self.trozo(t);
        }
        if self.entrada.len() + resto.len() > MAXIMO {
            return Err(String::from("la red mandó un mensaje EAP demasiado largo"));
        }
        self.entrada.extend_from_slice(resto);
        if banderas & MAS != 0 {
            return Ok(vec![t, 0]);
        }
        let entrada = core::mem::take(&mut self.entrada);
        self.salida = tunel.girar(&entrada);
        self.enviado = 0;
        self.trozo(t)
    }

    /// El siguiente trozo de lo que hay que mandar; vacío, es un acuse.
    fn trozo(&mut self, t: u8) -> Result<Vec<u8>, String> {
        let queda = &self.salida[self.enviado.min(self.salida.len())..];
        let n = queda.len().min(TROZO);
        let mut banderas = 0;
        if n < queda.len() {
            banderas |= MAS;
        }
        let primero = self.enviado == 0 && n < queda.len();
        if primero {
            banderas |= LARGO;
        }
        let mut r = vec![t, banderas];
        if primero {
            r.extend_from_slice(&(queda.len() as u32).to_be_bytes());
        }
        r.extend_from_slice(&queda[..n]);
        self.enviado += n;
        Ok(r)
    }
}
