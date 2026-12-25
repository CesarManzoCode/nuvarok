//! Un puerto serie, y el aparato que cuelga de él.

use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::fallo::Fallo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paridad {
    Ninguna,
    Par,
    Impar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModoSerie {
    pub baudios: u32,
    pub bits: u8,
    pub paridad: Paridad,
    /// 1 o 2.
    pub paradas: u8,
    /// Control de flujo por RTS y CTS.
    pub flujo: bool,
}

/// Estado de las líneas de control del otro lado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lineas {
    pub cts: bool,
    pub dsr: bool,
    pub ri: bool,
    pub cd: bool,
}

pub trait PuertoSerie: Send {
    fn modo(&self) -> ModoSerie;
    /// Cambia el modo después de mandar lo pendiente.
    fn fijar_modo(&mut self, modo: ModoSerie) -> Result<(), Fallo>;
    /// Escribe entero.
    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo>;
    /// Lo que haya llegado, sin esperar; 0 si nada.
    fn leer(&self, destino: &mut [u8]) -> Result<usize, Fallo>;
    /// Llega el aviso `aviso` cuando pasa a haber algo que leer.
    fn avisar_lectura(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    /// Tira lo recibido y lo que falte mandar.
    fn vaciar(&self) -> Result<(), Fallo>;
    fn fijar_dtr_rts(&self, dtr: bool, rts: bool) -> Result<(), Fallo>;
    fn lineas(&self) -> Result<Lineas, Fallo>;
    /// Sujeta la línea en corte estos milisegundos.
    fn corte(&self, ms: u32) -> Result<(), Fallo>;
    /// El aparato del ACPI que cuelga del puerto (Bluetooth, GPS), si lo tiene.
    fn acpi(&self) -> Option<&dyn AparatoAcpi>;
}
