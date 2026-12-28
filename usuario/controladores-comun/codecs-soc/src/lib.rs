//! Los códecs y amplificadores que cuelgan de un DSP de audio: por I²C o SPI con
//! un enlace I²S/TDM, o por SoundWire. Los usa el módulo `ctl-sonido-codecs` y
//! las tarjetas (DSP de Intel y de AMD) como `codec_incluido` de sus
//! periféricos SoundWire.
//!
//! `codec_i2c`, `codec_spi` y `codec_soundwire` identifican el chip, lo arrancan
//! y devuelven el `CodecSonido`.

#![no_std]

extern crate alloc;

pub mod acceso;
pub mod calibracion;
pub mod chip;
pub mod maquina;
pub mod motor;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::{Recurso, Valor};
use controlador::buses::i2c::AparatoI2c;
use controlador::buses::spi::AparatoSpi;
use controlador::familias::sonido::{AparatoSoundWire, CodecSonido};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware, Identidad};

use acceso::{Acceso, Forma, Via};
use chip::{Chip, Entorno};
use maquina::Maquina;

/// Lo que se le pasa a un códec además de sus registros.
pub struct Medios {
    pub avisos: Avisos,
    pub firmware: Firmware,
    pub diario: Diario,
    pub maquina: Maquina,
}

/// Un chip reconocido: cómo son sus registros y cómo se maneja.
pub(crate) struct Reconocido {
    pub forma: Forma,
    pub chip: Box<dyn Chip>,
    /// Valores de reinicio de los que no se dejan leer (órdenes de 9 bits).
    pub nueve_bits: Option<&'static [(u32, u32)]>,
}

impl Reconocido {
    pub(crate) fn de(forma: Forma, chip: Box<dyn Chip>) -> Reconocido {
        Reconocido { forma, chip, nueve_bits: None }
    }
}

fn armar(r: Reconocido, via: Via, ids: Vec<String>, indice: u8, medios: Medios) -> Result<Box<dyn CodecSonido>, Fallo> {
    let acceso = match r.nueve_bits {
        Some(reinicio) => Acceso::nueve_bits(via, reinicio),
        None => Acceso::nuevo(via, r.forma),
    };
    let entorno = Entorno { firmware: medios.firmware, diario: medios.diario, ids, indice, maquina: medios.maquina };
    Ok(Box::new(motor::Codec::nuevo(r.chip, acceso, entorno, medios.avisos)?))
}

/// El códec de un aparato I²C elegido por sus nombres ACPI.
pub fn codec_i2c(aparato: Box<dyn AparatoI2c>, identidad: &Identidad, mut medios: Medios) -> Result<Box<dyn CodecSonido>, Fallo> {
    // Sin tarjeta que lo diga, el subsistema de la placa es su `_SUB`.
    if medios.maquina.sistema.is_none()
        && let Some(Ok(Valor::Texto(s))) = aparato.acpi().map(|a| a.evaluar("_SUB", &[]))
    {
        medios.maquina.sistema = Some(s);
    }
    // Un aparato del ACPI puede traer varios amplificadores iguales: cuál es
    // este lo dice el lugar de su dirección entre las suyas.
    if let Some(Ok(recursos)) = aparato.acpi().map(|a| a.recursos()) {
        let direcciones: Vec<u16> = recursos
            .iter()
            .filter_map(|r| match r {
                Recurso::I2c { direccion, .. } => Some(*direccion),
                _ => None,
            })
            .collect();
        if let Some(i) = direcciones.iter().position(|&d| d == aparato.direccion()) {
            medios.maquina.posicion = (i, direcciones.len());
        }
    }
    let ids = identidad.textos.clone();
    let direccion = aparato.direccion();
    let r = ids
        .iter()
        .find_map(|id| catalogo::por_acpi(id, false, direccion))
        .ok_or_else(|| Fallo::no_soportado(&format!("el códec I²C {}", ids.join(", "))))?;
    armar(r, Via::I2c(aparato), ids, direccion as u8, medios)
}

/// El códec de un aparato SPI elegido por sus nombres ACPI.
pub fn codec_spi(aparato: Box<dyn AparatoSpi>, identidad: &Identidad, mut medios: Medios) -> Result<Box<dyn CodecSonido>, Fallo> {
    if medios.maquina.sistema.is_none()
        && let Some(Ok(Valor::Texto(s))) = aparato.acpi().map(|a| a.evaluar("_SUB", &[]))
    {
        medios.maquina.sistema = Some(s);
    }
    let ids = identidad.textos.clone();
    let r = ids
        .iter()
        .find_map(|id| catalogo::por_acpi(id, true, 0))
        .ok_or_else(|| Fallo::no_soportado(&format!("el códec SPI {}", ids.join(", "))))?;
    armar(r, Via::Spi(aparato), ids, 0, medios)
}

/// El códec de un periférico SoundWire.
pub fn codec_soundwire(aparato: Box<dyn AparatoSoundWire>, medios: Medios) -> Result<Box<dyn CodecSonido>, Fallo> {
    let (fabricante, pieza, unico) = (aparato.fabricante(), aparato.pieza(), aparato.unico());
    let r = catalogo::por_soundwire(fabricante, pieza, aparato.clase())
        .ok_or_else(|| Fallo::no_soportado(&format!("el periférico SoundWire {:04x}:{:04x}", fabricante, pieza)))?;
    let ids = alloc::vec![format!("soundwire/{:04x}:{:04x}", fabricante, pieza)];
    armar(r, Via::Sdw(aparato), ids, unico, medios)
}

/// Si hay controlador para ese periférico SoundWire.
pub fn hay_soundwire(fabricante: u16, pieza: u16) -> bool {
    catalogo::por_soundwire(fabricante, pieza, 0).is_some()
}

/// Si ese nombre ACPI es de un códec o amplificador que se maneja aquí (para
/// `puerto_para` de una tarjeta).
pub fn hay_acpi(id: &str) -> bool {
    catalogo::por_acpi(id, false, 0).is_some()
}

mod acf;
mod aw88399;
mod catalogo;
mod cs42l42;
mod cs42l43;
mod cirrus_amp;
mod cirrus_fw;
mod cs_dsp;
mod dialog;
mod everest;
mod maxim;
mod nuvoton;
mod tas;
mod tas_cal;
mod tas_dsp;
mod wolfson;
mod realtek_amp;
mod realtek_sdca;
mod realtek_sdw;
mod rt5640;
mod rt5645;
mod rt5682;
pub mod tabla;
