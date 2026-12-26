//! Módulo del Ethernet Intel de 2,5 Gbit/s: I225, I226 (y el I221-V). El motor
//! es `intel-gbe`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;

use alloc::boxed::Box;

use controlador::familias::red::{ControladorRed, Red};
use controlador::{Contexto, Fallo, Regla};
use intel_gbe::{INTEL, Motor};

use chip::Chip;

macro_rules! reglas {
    ($($id:literal),+) => {
        &[$(Regla::pci(INTEL, $id)),+]
    };
}

controlador::modulo! {
    nombre: "ctl-red-igc",
    familia: Red,
    reglas: reglas!(
        0x15f2, 0x15f3, 0x15f7, 0x15f8, 0x15fd, 0x0d9f, 0x3100, 0x3101, 0x3102, 0x5502, 0x5503,
        0x125b, 0x125c, 0x125d, 0x125e, 0x125f
    ),
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    Motor::iniciar(contexto, false, |_, _, _| Ok(Chip::nuevo()))
}
