//! Módulo del Ethernet Realtek RTL8139/8100/8101/8130 y del RTL8139C+. El modo
//! original está en `viejo.rs` y el C+ en `plus.rs`; aquí se elige según la
//! revisión PCI (0x20 en adelante es C+) y se une con la familia `red`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod plus;
mod regs;
mod viejo;

use alloc::boxed::Box;

use controlador::familias::red::{ControladorRed, Red};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-red-rtl8139",
    familia: Red,
    reglas: &[
        Regla::pci(0x10ec, 0x8139),
        Regla::pci(0x10ec, 0x8138),
        Regla::pci(0x1113, 0x1211),
        Regla::pci(0x1500, 0x1360),
        Regla::pci(0x4033, 0x1360),
        Regla::pci(0x1186, 0x1300),
        Regla::pci(0x1186, 0x1340),
        Regla::pci(0x13d1, 0xab06),
        Regla::pci(0x1259, 0xa117),
        Regla::pci(0x1259, 0xa11e),
        Regla::pci(0x14ea, 0xab06),
        Regla::pci(0x14ea, 0xab07),
        Regla::pci(0x11db, 0x1234),
        Regla::pci(0x1432, 0x9130),
        Regla::pci(0x02ac, 0x1012),
        Regla::pci(0x018a, 0x0106),
        Regla::pci(0x126c, 0x1211),
        Regla::pci(0x1743, 0x8139),
        Regla::pci(0x021b, 0x8139),
        Regla::pci(0x16ec, 0xab06),
        Regla::pci(0x0357, 0x000a),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    Ok(Box::new(chip::Chip::iniciar(contexto)?))
}
