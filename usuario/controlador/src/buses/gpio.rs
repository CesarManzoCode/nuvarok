//! Líneas de E/S de propósito general.

use alloc::boxed::Box;
use alloc::string::String;

use crate::avisos::Avisos;
use crate::fallo::Fallo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tiro {
    /// Como lo dejó el firmware.
    Igual,
    Ninguno,
    Arriba,
    Abajo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disparo {
    FlancoSubida,
    FlancoBajada,
    AmbosFlancos,
    NivelAlto,
    NivelBajo,
}

/// Lo que implementa un controlador de GPIO.
pub trait Gpio: Send + Sync {
    fn nombre(&self) -> String;
    fn cantidad(&self) -> u32;
    /// Toma una línea; `Causa::Rechazado` si ya es de otro o del firmware.
    fn tomar(&self, linea: u32) -> Result<Box<dyn LineaGpio>, Fallo>;
}

/// Una línea tomada; se devuelve al soltarla.
pub trait LineaGpio: Send {
    fn leer(&self) -> Result<bool, Fallo>;
    /// La deja de salida con ese nivel, sin pasar por el otro.
    fn escribir(&self, alto: bool) -> Result<(), Fallo>;
    fn entrada(&self, tiro: Tiro) -> Result<(), Fallo>;
    /// Filtro de rebotes; `NoSoportado` si no lo tiene.
    fn fijar_rebote(&self, us: u32) -> Result<(), Fallo>;
    /// Sus disparos llegan como el aviso `aviso`. Uno de nivel no se repite
    /// hasta `confirmar`.
    fn vincular(&self, disparo: Disparo, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    fn confirmar(&self) -> Result<(), Fallo>;
}
