//! Lo que cada norma pone de lo suyo para decodificar un cuadro.

use alloc::vec::Vec;

use crate::interfaz::{Falla, R};

/// Un cuadro listo para mandarlo al motor.
pub struct Preparado {
    /// El comprimido que lee el motor.
    pub flujo: Vec<u8>,
    /// Su parte del mensaje.
    pub parte: Vec<u8>,
    /// Las listas de escalado o las probabilidades del cuadro.
    pub tabla: Vec<u8>,
    pub ancho: u32,
    pub alto: u32,
    /// Bits por muestra del flujo.
    pub bits: u8,
}

pub trait Norma: Send {
    /// Lee `datos` (un cuadro, con lo que lo precede) y prepara lo que haya que
    /// mandar. `destino` es el búfer donde quedará y `referencias` los que
    /// siguen sirviendo de referencia.
    fn preparar(&mut self, datos: &[u8], destino: u32, referencias: &[u32]) -> R<Vec<Preparado>>;
}

/// Los fallos del lector de cabeceras, con la norma por delante.
pub fn leido<T>(norma: &str, r: Result<T, &'static str>) -> R<T> {
    r.map_err(|e| Falla::nueva(alloc::format!("{norma}: {e}")))
}
