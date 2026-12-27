//! Lo común de los Ethernet por USB: colas de transferencias, agregación de
//! envío, errores y recuperación, suspensión, retiro y contadores. Cada módulo
//! pone solo lo de su chip (`Chip`); `Adaptador` es su `ControladorRed`.

#![no_std]

extern crate alloc;

mod adaptador;
pub mod mii;
mod usb;
pub mod util;

pub use adaptador::{Adaptador, Chip, Medidas, Puntos, Recibo, suma_si};
pub use usb::Usb;

/// Las ayudas que usa casi todo módulo.
pub mod preludio {
    pub use alloc::boxed::Box;
    pub use alloc::format;
    pub use alloc::string::String;
    pub use alloc::vec::Vec;

    pub use controlador::familias::red::{
        Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Red, Suma, velocidades,
    };
    pub use controlador::modulo::Diario;
    pub use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};

    pub use crate::util::*;
    pub use crate::{Adaptador, Chip, Medidas, Puntos, Recibo, Usb, mii, suma_si};
}
