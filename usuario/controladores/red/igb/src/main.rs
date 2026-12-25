//! Módulo del Ethernet Intel de la línea igb: 82575, 82576, 82580, DH89xxCC,
//! I350, I354, I210 e I211. El motor es `intel-gbe`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;

use alloc::boxed::Box;

use controlador::familias::red::{ControladorRed, Red};
use controlador::{Contexto, Fallo, Regla};
use intel_gbe::{INTEL, Motor};

use chip::{Chip, Modelo};

/// Una regla por identificador; `dato` es el modelo (`Modelo::de`).
macro_rules! reglas {
    ($($modelo:literal: $($id:literal),+;)+) => {
        &[$($(Regla::pci(INTEL, $id).dato($modelo)),+),+]
    };
}

controlador::modulo! {
    nombre: "ctl-red-igb",
    familia: Red,
    reglas: reglas! {
        0: 0x10a7, 0x10a9, 0x10d6;
        1: 0x10c9, 0x10e6, 0x10e7, 0x10e8, 0x150a, 0x150d, 0x1518, 0x1526;
        2: 0x150e, 0x150f, 0x1510, 0x1511, 0x1516, 0x1527, 0x0438, 0x043a, 0x043c, 0x0440;
        3: 0x1521, 0x1522, 0x1523, 0x1524, 0x1546;
        4: 0x1f40, 0x1f41, 0x1f45;
        5: 0x1531, 0x1533, 0x1536, 0x1537, 0x1538, 0x157b, 0x157c;
        6: 0x1539;
    },
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let modelo = Modelo::de(contexto.dato)?;
    Motor::iniciar(contexto, false, |_, regs, _| Ok(Chip::nuevo(modelo, regs)))
}
