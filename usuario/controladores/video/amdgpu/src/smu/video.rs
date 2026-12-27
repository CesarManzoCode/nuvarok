//! Encender y apagar el motor de video por el procesador de energía. El motor
//! viene apagado: sin el mensaje sus registros no contestan.

use crate::gpu::registros::Reg;
use crate::interfaz::{R, Registros};
use crate::smu::v12::{Mensaje, hablar, mandar};

#[derive(Clone, Copy)]
pub enum CorrienteVideo {
    /// Las integradas que arranca `arranque`.
    V12,
    Buzon { buzon: (Reg, Reg, Reg), encender: u32, apagar: u32, argumento: u32 },
    /// Ese procesador de energía no lo gobierna desde aquí: queda como lo dejó
    /// el firmware.
    Ninguna,
}

impl CorrienteVideo {
    pub fn poner(self, regs: &dyn Registros, encender: bool) -> R<()> {
        match self {
            CorrienteVideo::V12 => mandar(regs, if encender { Mensaje::EncenderVcn } else { Mensaje::ApagarVcn }, 0).map(drop),
            CorrienteVideo::Buzon { buzon, encender: subir, apagar, argumento } => {
                if encender {
                    hablar(regs, buzon, "encender el video", subir, argumento).map(drop)
                } else {
                    hablar(regs, buzon, "apagar el video", apagar, 0).map(drop)
                }
            }
            CorrienteVideo::Ninguna => Ok(()),
        }
    }
}
