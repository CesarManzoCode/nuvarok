//! SPI: el bus, y un aparato que cuelga de él.

use alloc::string::String;

use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::fallo::Fallo;

/// Cómo se le habla a un aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModoSpi {
    pub velocidad: u32,
    /// El reloj descansa en alto.
    pub polaridad: bool,
    /// Se lee en el segundo flanco.
    pub fase: bool,
    pub bits_por_palabra: u8,
    pub primero_bajo: bool,
    /// La selección se activa en alto.
    pub seleccion_alta: bool,
}

/// Un tramo de una transacción: la selección sigue activa de uno a otro.
pub enum Tramo<'a> {
    Escribir(&'a [u8]),
    Leer(&'a mut [u8]),
    /// Escribe y lee a la vez, lo mismo de largo.
    Ambos(&'a [u8], &'a mut [u8]),
    /// Espera estos microsegundos.
    Pausa(u32),
}

/// Lo que implementa un controlador de SPI.
pub trait BusSpi: Send + Sync {
    fn nombre(&self) -> String;
    fn velocidad_maxima(&self) -> u32;
    fn selecciones(&self) -> u8;
    /// Bytes que caben en una transacción (`usize::MAX` si da igual).
    fn maximo(&self) -> usize;
    fn transferir(&self, seleccion: u8, modo: &ModoSpi, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo>;
}

/// Un aparato de SPI con su selección y sus líneas ya resueltas.
pub trait AparatoSpi: Send {
    fn modo(&self) -> ModoSpi;
    fn fijar_modo(&mut self, modo: ModoSpi) -> Result<(), Fallo>;
    fn maximo(&self) -> usize;
    fn transferir(&self, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo>;
    fn acpi(&self) -> Option<&dyn AparatoAcpi>;
    /// Como en `AparatoI2c`.
    fn vincular_interrupcion(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    fn confirmar_interrupcion(&self) -> Result<(), Fallo>;
}
