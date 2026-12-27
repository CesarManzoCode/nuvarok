//! Tarjetas inteligentes para programas: las órdenes de ISO 7816-4 sobre un
//! `LectorTarjetas`, y las aplicaciones PIV y OpenPGP.
//!
//! Declaración: `docs/declaraciones/tarjetas.md`.

#![no_std]

extern crate alloc;

pub mod claves;
pub mod openpgp;
pub mod piv;
pub mod tlv;

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

pub use controlador::familias::periferico::LectorTarjetas;

const PLAZO_MS: u32 = 5_000;
/// Lo que puede tardar una tarjeta que genera una clave.
pub const PLAZO_GENERAR_MS: u32 = 120_000;
const MAX_RESPUESTA: usize = 1 << 20;

// Instrucciones de ISO 7816-4 y 7816-8.
pub const VERIFICAR: u8 = 0x20;
pub const CAMBIAR_REFERENCIA: u8 = 0x24;
pub const REPONER_INTENTOS: u8 = 0x2c;
pub const GENERAR_PAR: u8 = 0x47;
pub const AZAR: u8 = 0x84;
pub const AUTENTICAR_INTERNA: u8 = 0x88;
pub const SELECCIONAR: u8 = 0xa4;
pub const LEER_BINARIO: u8 = 0xb0;
pub const MAS_RESPUESTA: u8 = 0xc0;
pub const LEER_DATO: u8 = 0xca;
pub const ESCRIBIR_BINARIO: u8 = 0xd6;
pub const ESCRIBIR_DATO: u8 = 0xda;

/// Lo que dice una palabra de estado.
pub fn nombre_estado(sw: u16) -> &'static str {
    match sw {
        0x9000 => "bien",
        0x6281 => "los datos pueden estar dañados",
        0x6282 => "el archivo terminó antes",
        0x6300 => "la comprobación falló",
        0x63c0..=0x63cf => "PIN equivocado",
        0x6581 => "fallo de memoria de la tarjeta",
        0x6700 => "largo equivocado",
        0x6982 => "falta verificar el PIN o la clave",
        0x6983 => "PIN bloqueado",
        0x6984 => "la referencia no sirve",
        0x6985 => "no se cumplen las condiciones de uso",
        0x6986 => "orden no permitida",
        0x6a80 => "datos incorrectos",
        0x6a81 => "función que la tarjeta no tiene",
        0x6a82 => "no existe el archivo u objeto",
        0x6a84 => "no hay sitio",
        0x6a86 => "parámetros P1 o P2 incorrectos",
        0x6a88 => "no existen los datos pedidos",
        0x6b00 => "parámetros incorrectos",
        0x6d00 => "instrucción que la tarjeta no tiene",
        0x6e00 => "clase que la tarjeta no tiene",
        0x6f00 => "error sin precisar",
        _ => "estado de la tarjeta",
    }
}

/// El fallo de una palabra de estado. El número queda en el texto.
pub fn fallo_estado(que: &str, sw: u16) -> Fallo {
    let causa = match sw {
        0x6a81 | 0x6d00 | 0x6e00 => Causa::NoSoportado,
        0x6a84 => Causa::Lleno,
        _ => Causa::Rechazado,
    };
    Fallo::nuevo(causa, format!("{}: {} ({:04x})", que, nombre_estado(sw), sw))
}

/// Intentos que quedan según un `63Cx`; 0 si está bloqueado.
pub fn intentos(sw: u16) -> Option<u8> {
    match sw {
        0x63c0..=0x63cf => Some((sw & 0x0f) as u8),
        0x6983 => Some(0),
        _ => None,
    }
}

/// Una respuesta: los datos y SW1 SW2.
pub struct Respuesta {
    pub datos: Vec<u8>,
    pub estado: u16,
}

impl Respuesta {
    pub fn exigir(self, que: &str) -> Result<Vec<u8>, Fallo> {
        if self.estado == 0x9000 { Ok(self.datos) } else { Err(fallo_estado(que, self.estado)) }
    }
}

/// Una tarjeta encendida en una ranura de un lector.
pub struct Tarjeta<'a> {
    lector: &'a dyn LectorTarjetas,
    ranura: u8,
    atr: Vec<u8>,
    extendida: bool,
}

impl<'a> Tarjeta<'a> {
    pub fn encender(lector: &'a dyn LectorTarjetas, ranura: u8) -> Result<Tarjeta<'a>, Fallo> {
        let atr = lector.encender(ranura)?;
        Ok(Tarjeta { lector, ranura, atr, extendida: false })
    }

    pub fn atr(&self) -> &[u8] {
        &self.atr
    }

    /// Manda largos extendidos en vez de encadenar. Solo si la tarjeta lo
    /// declara y el lector puede.
    pub fn usar_extendida(&mut self, si: bool) {
        self.extendida = si && self.lector.info().apdu_extendida;
    }

    fn una(&self, apdu: &[u8], plazo_ms: u32) -> Result<Respuesta, Fallo> {
        let mut datos = self.lector.transmitir(self.ranura, apdu, plazo_ms)?;
        let n = datos.len().checked_sub(2).ok_or_else(|| Fallo::protocolo("la tarjeta contestó sin SW1 SW2"))?;
        let estado = u16::from_be_bytes([datos[n], datos[n + 1]]);
        datos.truncate(n);
        Ok(Respuesta { datos, estado })
    }

    /// Una orden entera: encadena si los datos no caben (`CLA | 0x10`), pide el
    /// resto con `GET RESPONSE` y repite con el largo que pida la tarjeta.
    /// `esperada` es cuánto se quiere de vuelta: `None` nada, 0 todo lo que haya.
    pub fn orden(
        &self,
        cla: u8,
        ins: u8,
        p1: u8,
        p2: u8,
        datos: &[u8],
        esperada: Option<u16>,
        plazo_ms: u32,
    ) -> Result<Respuesta, Fallo> {
        let armar = |cla: u8, parte: &[u8], le: Option<u16>| -> Vec<u8> {
            let larga = parte.len() > 255 || le.is_some_and(|l| l > 256);
            let mut a = alloc::vec![cla, ins, p1, p2];
            if larga {
                a.push(0);
                if !parte.is_empty() {
                    a.extend_from_slice(&(parte.len() as u16).to_be_bytes());
                    a.extend_from_slice(parte);
                }
                if let Some(l) = le {
                    a.extend_from_slice(&l.to_be_bytes());
                }
            } else {
                if !parte.is_empty() {
                    a.push(parte.len() as u8);
                    a.extend_from_slice(parte);
                }
                if let Some(l) = le {
                    // 0 y 256 se escriben 00.
                    a.push(l as u8);
                }
            }
            a
        };
        let mut resto = datos;
        let tope = if self.extendida { usize::from(u16::MAX) } else { 255 };
        while resto.len() > tope {
            let (parte, sigue) = resto.split_at(tope);
            let r = self.una(&armar(cla | 0x10, parte, None), plazo_ms)?;
            if r.estado != 0x9000 {
                return Ok(r);
            }
            resto = sigue;
        }
        let mut r = self.una(&armar(cla, resto, esperada), plazo_ms)?;
        if r.estado >> 8 == 0x6c {
            // La tarjeta dice el largo exacto.
            r = self.una(&armar(cla, resto, Some(r.estado & 0xff)), plazo_ms)?;
        }
        while r.estado >> 8 == 0x61 {
            if r.datos.len() > MAX_RESPUESTA {
                return Err(Fallo::protocolo("la tarjeta no termina de contestar"));
            }
            let mas = self.una(&[cla & 0x03, MAS_RESPUESTA, 0, 0, r.estado as u8], plazo_ms)?;
            if mas.datos.is_empty() && mas.estado >> 8 == 0x61 {
                return Err(Fallo::protocolo("la tarjeta promete datos y no los da"));
            }
            r.datos.extend_from_slice(&mas.datos);
            r.estado = mas.estado;
        }
        Ok(r)
    }

    /// Selecciona una aplicación por su AID y devuelve lo que diga de sí.
    pub fn seleccionar(&self, aid: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.orden(0, SELECCIONAR, 0x04, 0x00, aid, Some(0), PLAZO_MS)?.exigir("seleccionar la aplicación")
    }

    /// Selecciona un archivo por su identificador, sin pedir su descripción.
    pub fn seleccionar_archivo(&self, id: u16) -> Result<(), Fallo> {
        self.orden(0, SELECCIONAR, 0x00, 0x0c, &id.to_be_bytes(), None, PLAZO_MS)?.exigir("seleccionar el archivo").map(drop)
    }

    /// Lee del archivo seleccionado desde `desde` (hasta 32767).
    pub fn leer_binario(&self, desde: u16, cuantos: u16) -> Result<Vec<u8>, Fallo> {
        if desde > 0x7fff {
            return Err(Fallo::nuevo(Causa::Argumento, "el desplazamiento pasa de 32767"));
        }
        let [a, b] = desde.to_be_bytes();
        let r = self.orden(0, LEER_BINARIO, a, b, &[], Some(cuantos), PLAZO_MS)?;
        if r.estado == 0x6282 {
            return Ok(r.datos);
        }
        r.exigir("leer el archivo")
    }

    pub fn escribir_binario(&self, desde: u16, datos: &[u8]) -> Result<(), Fallo> {
        if usize::from(desde) + datos.len() > 0x8000 {
            return Err(Fallo::nuevo(Causa::Argumento, "lo escrito pasa de 32767"));
        }
        let mut pos = desde;
        for parte in datos.chunks(255) {
            let [a, b] = pos.to_be_bytes();
            self.orden(0, ESCRIBIR_BINARIO, a, b, parte, None, PLAZO_MS)?.exigir("escribir el archivo")?;
            pos = pos.saturating_add(parte.len() as u16);
        }
        Ok(())
    }

    /// Bytes al azar de la tarjeta.
    pub fn azar(&self, cuantos: u16) -> Result<Vec<u8>, Fallo> {
        self.orden(0, AZAR, 0, 0, &[], Some(cuantos), PLAZO_MS)?.exigir("pedir azar")
    }
}
