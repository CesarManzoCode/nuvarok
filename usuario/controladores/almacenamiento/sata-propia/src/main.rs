//! Controladoras SATA con registros propios: Silicon Image, NVIDIA nForce,
//! Promise y Marvell. Cada chip es un `disco_ata::Chip`; los discos los lleva el
//! servidor común.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{ControladorAlmacenamiento, Contexto};
use controlador::{AparatoModulo, Con, Diario, Fallo};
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
        controlador::Regla::pci(0x1095, 0x3112), controlador::Regla::pci(0x1095, 0x0240),
        controlador::Regla::pci(0x1095, 0x3512), controlador::Regla::pci(0x1095, 0x3114),
        controlador::Regla::pci(0x1002, 0x436e), controlador::Regla::pci(0x1002, 0x4379),
        controlador::Regla::pci(0x1002, 0x437a),
        controlador::Regla::pci(0x1095, 0x3124), controlador::Regla::pci(0x8086, 0x3124),
        controlador::Regla::pci(0x1095, 0x3132), controlador::Regla::pci(0x1095, 0x0242),
        controlador::Regla::pci(0x1095, 0x0244), controlador::Regla::pci(0x1095, 0x3131),
        controlador::Regla::pci(0x1095, 0x3531),
        // NVIDIA nForce en modo SATA.
        controlador::Regla::pci(0x10de, 0x008e), controlador::Regla::pci(0x10de, 0x00e3),
        controlador::Regla::pci(0x10de, 0x00ee), controlador::Regla::pci(0x10de, 0x0054),
        controlador::Regla::pci(0x10de, 0x0055), controlador::Regla::pci(0x10de, 0x0036),
        controlador::Regla::pci(0x10de, 0x003e), controlador::Regla::pci(0x10de, 0x0266),
        controlador::Regla::pci(0x10de, 0x0267), controlador::Regla::pci(0x10de, 0x037e),
        controlador::Regla::pci(0x10de, 0x037f), controlador::Regla::pci(0x10de, 0x03e7),
        controlador::Regla::pci(0x10de, 0x03f6), controlador::Regla::pci(0x10de, 0x03f7),
        // Promise.
        controlador::Regla::pci(0x105a, 0x3371), controlador::Regla::pci(0x105a, 0x3373),
        controlador::Regla::pci(0x105a, 0x3375), controlador::Regla::pci(0x105a, 0x3376),
        controlador::Regla::pci(0x105a, 0x3570), controlador::Regla::pci(0x105a, 0x3571),
        controlador::Regla::pci(0x105a, 0x3574), controlador::Regla::pci(0x105a, 0x3577),
        controlador::Regla::pci(0x105a, 0x3d73), controlador::Regla::pci(0x105a, 0x3d75),
        controlador::Regla::pci(0x105a, 0x3318), controlador::Regla::pci(0x105a, 0x3319),
        controlador::Regla::pci(0x105a, 0x3515), controlador::Regla::pci(0x105a, 0x3519),
        controlador::Regla::pci(0x105a, 0x3d17), controlador::Regla::pci(0x105a, 0x3d18),
        controlador::Regla::pci(0x105a, 0x6629),
        // Marvell, HighPoint (TTI) y Adaptec.
        controlador::Regla::pci(0x11ab, 0x5040), controlador::Regla::pci(0x11ab, 0x5041),
        controlador::Regla::pci(0x11ab, 0x5080), controlador::Regla::pci(0x11ab, 0x5081),
        controlador::Regla::pci(0x11ab, 0x6040), controlador::Regla::pci(0x11ab, 0x6041),
        controlador::Regla::pci(0x11ab, 0x6042), controlador::Regla::pci(0x11ab, 0x6080),
        controlador::Regla::pci(0x11ab, 0x6081), controlador::Regla::pci(0x11ab, 0x7042),
        controlador::Regla::pci(0x1103, 0x1720), controlador::Regla::pci(0x1103, 0x1740),
        controlador::Regla::pci(0x1103, 0x1742), controlador::Regla::pci(0x1103, 0x2300),
        controlador::Regla::pci(0x1103, 0x2310), controlador::Regla::pci(0x9005, 0x0241),
        controlador::Regla::pci(0x9005, 0x0243),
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
