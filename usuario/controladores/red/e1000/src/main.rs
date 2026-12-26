//! Módulo del Ethernet Intel 8254x (PCI y PCI-X), incluido el que emulan las
//! máquinas virtuales (82540EM, 82545EM, 82543GC). El motor es `intel-gbe`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;

use alloc::boxed::Box;

use controlador::familias::red::{ControladorRed, Red};
use controlador::pci::capacidades::Capacidades;
use controlador::{Con, Contexto, Fallo, Regla};
use intel_gbe::{INTEL, Motor};

use chip::{Chip, Modelo};

/// Una regla por identificador; `dato` es el modelo (`Modelo::de`).
macro_rules! reglas {
    ($($modelo:literal: $($id:literal),+;)+) => {
        &[$($(Regla::pci(INTEL, $id).dato($modelo)),+),+]
    };
}

controlador::modulo! {
    nombre: "ctl-red-e1000",
    familia: Red,
    reglas: reglas! {
        0: 0x1000;
        1: 0x1001, 0x1004;
        2: 0x1008, 0x1009, 0x100c, 0x100d;
        3: 0x100e, 0x1015, 0x1016, 0x1017, 0x101e;
        4: 0x100f, 0x1011, 0x1026, 0x1027, 0x1028;
        5: 0x1010, 0x1012, 0x101d, 0x1079, 0x107a, 0x107b, 0x108a, 0x1099, 0x10b5;
        6: 0x1013, 0x1014, 0x1018, 0x1076, 0x1077, 0x1078, 0x107c;
        7: 0x1019, 0x101a, 0x1075;
        8: 0x2e6e;
    },
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let modelo = Modelo::de(contexto.dato)?;
    Motor::iniciar(contexto, modelo == Modelo::E82542, |aparato, regs, _| {
        let id = Capacidades::de(aparato).leer16(2).con("leer el identificador del chip")?;
        Ok(Chip::nuevo(modelo, id, regs))
    })
}
