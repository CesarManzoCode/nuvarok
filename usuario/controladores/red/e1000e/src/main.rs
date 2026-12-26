//! Módulo del Ethernet Intel PCIe de la línea e1000e: 82571 a 82583, 80003 y
//! los integrados en el chipset, de ICH8 a los PCH (I217, I218, I219). El motor
//! es `intel-gbe`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod kmrn;
mod pch;
mod viejos;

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
    nombre: "ctl-red-e1000e",
    familia: Red,
    reglas: reglas! {
        // 82571, 82572, 82573, 82574, 82583 y 80003ES2LAN.
        0: 0x105e, 0x105f, 0x1060, 0x10a4, 0x10a5, 0x10bc, 0x10d5, 0x10d9, 0x10da;
        1: 0x107d, 0x107e, 0x107f, 0x10b9;
        2: 0x108b, 0x108c, 0x109a;
        3: 0x10d3, 0x10f6;
        4: 0x150c;
        5: 0x1096, 0x1098, 0x10ba, 0x10bb;
        // ICH8, ICH9, ICH10.
        6: 0x1049, 0x104a, 0x104b, 0x104c, 0x104d, 0x10c4, 0x10c5, 0x1501;
        7: 0x10bd, 0x10bf, 0x10c0, 0x10c2, 0x10c3, 0x10cb, 0x10cc, 0x10cd, 0x10ce, 0x10e5,
            0x10f5, 0x294c;
        8: 0x10de, 0x10df, 0x1525;
        // PCH: 82577/82578, 82579.
        9: 0x10ea, 0x10eb, 0x10ef, 0x10f0;
        10: 0x1502, 0x1503;
        // I217 e I218.
        11: 0x153a, 0x153b, 0x155a, 0x1559, 0x15a0, 0x15a1, 0x15a2, 0x15a3;
        // I219, de Skylake en adelante.
        12: 0x156f, 0x1570, 0x15b7, 0x15b8, 0x15b9, 0x15d6, 0x15d7, 0x15d8, 0x15e3,
            0x15bb, 0x15bc, 0x15bd, 0x15be, 0x15df, 0x15e0, 0x15e1, 0x15e2,
            0x0d4c, 0x0d4d, 0x0d4e, 0x0d4f, 0x0d53, 0x0d55,
            0x15f4, 0x15f5, 0x15f9, 0x15fa, 0x15fb, 0x15fc,
            0x1a1c, 0x1a1d, 0x1a1e, 0x1a1f, 0x0dc5, 0x0dc6, 0x0dc7, 0x0dc8,
            0x550a, 0x550b, 0x550c, 0x550d, 0x550e, 0x550f, 0x5510, 0x5511,
            0x57a0, 0x57a1, 0x57b3, 0x57b4, 0x57b7, 0x57b8, 0x57b9, 0x57ba;
    },
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let modelo = Modelo::de(contexto.dato)?;
    Motor::iniciar(contexto, false, |aparato, regs, _| {
        let id = Capacidades::de(aparato).leer16(2).con("leer el identificador del chip")?;
        Ok(Chip::nuevo(modelo, id, regs))
    })
}
