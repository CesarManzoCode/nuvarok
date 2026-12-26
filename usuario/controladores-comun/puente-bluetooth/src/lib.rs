//! Los mensajes entre el servicio `bluetooth` y los módulos que manejan los
//! aparatos que él publica en el administrador (`entrada`, `sonido`, `red`).
//!
//! Van por un solo canal. El módulo pide con `llamar` (lleva respuesta) o con
//! `responder(0, …)` (sin ella); el servicio manda lo que no pidió nadie con
//! `escribir`. Todo mensaje empieza por su número como `u32`, siempre menor que
//! `2^31`: el bit alto de los primeros 4 bytes lo usa el núcleo para casar las
//! respuestas. Los enteros van con el menos significativo primero.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

pub use bluetooth_pila::datos::Lector;

pub mod hid;
pub mod red;
pub mod sonido;

/// Lo que cabe en un mensaje de datos de cualquiera de los protocolos.
pub const MAX_DATOS: usize = 16 * 1024;

/// Arma un mensaje.
#[derive(Default)]
pub struct Mensaje(pub Vec<u8>);

impl Mensaje {
    pub fn nuevo(numero: u32) -> Mensaje {
        Mensaje(numero.to_le_bytes().to_vec())
    }

    pub fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }

    pub fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(mut self, v: u64) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn resto(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }

    /// Con su largo (`u16`) delante; lo que pase de 65535 se corta.
    pub fn bytes(mut self, v: &[u8]) -> Self {
        let n = v.len().min(usize::from(u16::MAX));
        self.0.extend_from_slice(&(n as u16).to_le_bytes());
        self.0.extend_from_slice(&v[..n]);
        self
    }

    pub fn texto(self, v: &str) -> Self {
        self.bytes(v.as_bytes())
    }
}

/// Lee un campo con su largo delante.
pub fn bytes<'a>(l: &mut Lector<'a>) -> Option<&'a [u8]> {
    let n = l.u16()?;
    l.bytes(n.into())
}

pub fn texto(l: &mut Lector) -> Option<String> {
    bytes(l).map(|b| String::from_utf8_lossy(b).into_owned())
}

/// La respuesta a una petición: 0 y los datos, o 1 y el motivo.
pub fn respuesta(resultado: Result<&[u8], &str>) -> Vec<u8> {
    match resultado {
        Ok(d) => {
            let mut v = Vec::with_capacity(d.len().saturating_add(1));
            v.push(0);
            v.extend_from_slice(d);
            v
        }
        Err(t) => {
            let mut v = Vec::with_capacity(t.len().saturating_add(1));
            v.push(1);
            v.extend_from_slice(t.as_bytes());
            v
        }
    }
}

/// Lee lo que armó [`respuesta`].
pub fn leer_respuesta(datos: &[u8]) -> Result<&[u8], String> {
    match datos.split_first() {
        Some((0, d)) => Ok(d),
        Some((_, t)) => Err(String::from_utf8_lossy(t).into_owned()),
        None => Err(String::from("respuesta vacía del servicio de Bluetooth")),
    }
}
