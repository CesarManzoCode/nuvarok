//! Controladoras SATA con registros propios: Silicon Image, NVIDIA nForce,
//! Promise y Marvell. Cada chip es un `disco_ata::Chip`; los discos los lleva el
//! servidor común.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Con, Contexto, Fallo, Regla};
use disco_ata::{Chip, Servidor};

mod marvell;
mod nforce;
mod promise;
mod sil;
mod sil24;

controlador::modulo! {
    nombre: "ctl-almacenamiento-sata-propia",
    familia: Almacenamiento,
    reglas: &[
        // Silicon Image (y sus copias en ATI).
        Regla::pci(0x1095, 0x3112), Regla::pci(0x1095, 0x0240),
        Regla::pci(0x1095, 0x3512), Regla::pci(0x1095, 0x3114),
        Regla::pci(0x1002, 0x436e), Regla::pci(0x1002, 0x4379),
        Regla::pci(0x1002, 0x437a),
        Regla::pci(0x1095, 0x3124), Regla::pci(0x8086, 0x3124),
        Regla::pci(0x1095, 0x3132), Regla::pci(0x1095, 0x0242),
        Regla::pci(0x1095, 0x0244), Regla::pci(0x1095, 0x3131),
        Regla::pci(0x1095, 0x3531),
        // NVIDIA nForce en modo SATA.
        Regla::pci(0x10de, 0x008e), Regla::pci(0x10de, 0x00e3),
        Regla::pci(0x10de, 0x00ee), Regla::pci(0x10de, 0x0054),
        Regla::pci(0x10de, 0x0055), Regla::pci(0x10de, 0x0036),
        Regla::pci(0x10de, 0x003e), Regla::pci(0x10de, 0x0266),
        Regla::pci(0x10de, 0x0267), Regla::pci(0x10de, 0x037e),
        Regla::pci(0x10de, 0x037f), Regla::pci(0x10de, 0x03e7),
        Regla::pci(0x10de, 0x03f6), Regla::pci(0x10de, 0x03f7),
        // Promise.
        Regla::pci(0x105a, 0x3371), Regla::pci(0x105a, 0x3373),
        Regla::pci(0x105a, 0x3375), Regla::pci(0x105a, 0x3376),
        Regla::pci(0x105a, 0x3570), Regla::pci(0x105a, 0x3571),
        Regla::pci(0x105a, 0x3574), Regla::pci(0x105a, 0x3577),
        Regla::pci(0x105a, 0x3d73), Regla::pci(0x105a, 0x3d75),
        Regla::pci(0x105a, 0x3318), Regla::pci(0x105a, 0x3319),
        Regla::pci(0x105a, 0x3515), Regla::pci(0x105a, 0x3519),
        Regla::pci(0x105a, 0x3d17), Regla::pci(0x105a, 0x3d18),
        Regla::pci(0x105a, 0x6629),
        // Marvell, HighPoint (TTI) y Adaptec.
        Regla::pci(0x11ab, 0x5040), Regla::pci(0x11ab, 0x5041),
        Regla::pci(0x11ab, 0x5080), Regla::pci(0x11ab, 0x5081),
        Regla::pci(0x11ab, 0x6040), Regla::pci(0x11ab, 0x6041),
        Regla::pci(0x11ab, 0x6042), Regla::pci(0x11ab, 0x6080),
        Regla::pci(0x11ab, 0x6081), Regla::pci(0x11ab, 0x7042),
        Regla::pci(0x1103, 0x1720), Regla::pci(0x1103, 0x1740),
        Regla::pci(0x1103, 0x1742), Regla::pci(0x1103, 0x2300),
        Regla::pci(0x1103, 0x2310), Regla::pci(0x9005, 0x0241),
        Regla::pci(0x9005, 0x0243),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(c: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, diario, .. } = c;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("se esperaba un aparato PCI"));
    };
    let ids = aparato.config_leer(0, 4).con("AparatoConfigLeer(0)")? as u32;
    let (fabricante, id) = (ids as u16, (ids >> 16) as u16);
    Ok(match (fabricante, id) {
        (0x1095, 0x3112 | 0x0240 | 0x3512 | 0x3114) | (0x1002, _) => servir(sil::Sil::nuevo(aparato, fabricante, id)?, diario),
        (0x1095, _) | (0x8086, 0x3124) => servir(sil24::Sil24::nuevo(aparato, id)?, diario),
        (0x10de, _) => servir(nforce::Nforce::nuevo(aparato, id)?, diario),
        (0x105a, _) => servir(promise::Promise::nuevo(aparato, id)?, diario),
        (0x11ab | 0x1103 | 0x9005, _) => servir(marvell::Marvell::nuevo(aparato, fabricante, id)?, diario),
        _ => return Err(Fallo::no_soportado("aparato sin chip conocido")),
    })
}

fn servir<C: Chip + 'static>(chip: C, diario: Diario) -> Box<dyn ControladorAlmacenamiento> {
    Box::new(Servidor::nuevo(chip, diario))
}
