//! Módulo de los controladores Thunderbolt y USB4 dentro de los procesadores
//! Intel, de Ice Lake a Panther Lake y Wildcat Lake.
//!
//! La interfaz es la de siempre (`nhi`) más la energía y el controlador de
//! enlace, que van por la configuración PCI del aparato. Desde Lunar Lake no
//! hay firmware que administre las conexiones.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;

use controlador::familias::thunderbolt::{ControladorThunderbolt, DialectoFirmware, Thunderbolt};
use controlador::{Contexto, Fallo, Regla};
use nhi::Perfil;

const INTEL: u16 = 0x8086;

controlador::modulo! {
    nombre: "ctl-thunderbolt-intel-integrado",
    familia: Thunderbolt,
    reglas: &[
        Regla::pci(INTEL, 0x8A17).dato(0),
        Regla::pci(INTEL, 0x8A0D).dato(0),
        Regla::pci(INTEL, 0x9A1B).dato(1),
        Regla::pci(INTEL, 0x9A1D).dato(1),
        Regla::pci(INTEL, 0x9A1F).dato(2),
        Regla::pci(INTEL, 0x9A21).dato(2),
        Regla::pci(INTEL, 0x463E).dato(3),
        Regla::pci(INTEL, 0x466D).dato(3),
        Regla::pci(INTEL, 0xA73E).dato(4),
        Regla::pci(INTEL, 0xA76D).dato(4),
        Regla::pci(INTEL, 0x7EB2).dato(5),
        Regla::pci(INTEL, 0x7EC2).dato(6),
        Regla::pci(INTEL, 0x7EC3).dato(6),
        Regla::pci(INTEL, 0xA833).dato(7),
        Regla::pci(INTEL, 0xA834).dato(7),
        Regla::pci(INTEL, 0xE333).dato(8),
        Regla::pci(INTEL, 0xE334).dato(8),
        Regla::pci(INTEL, 0xE433).dato(9),
        Regla::pci(INTEL, 0xE434).dato(9),
        Regla::pci(INTEL, 0x4D33).dato(10),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// En el orden del `dato` de las reglas.
const CHIPS: [(&str, DialectoFirmware); 11] = [
    ("Thunderbolt 3 integrado de Ice Lake", DialectoFirmware::IceLake),
    ("Thunderbolt 4 integrado de Tiger Lake", DialectoFirmware::TigerLake),
    ("Thunderbolt 4 integrado de Tiger Lake-H", DialectoFirmware::TigerLake),
    ("Thunderbolt 4 integrado de Alder Lake", DialectoFirmware::TigerLake),
    ("Thunderbolt 4 integrado de Raptor Lake", DialectoFirmware::TigerLake),
    ("Thunderbolt 4 integrado de Meteor Lake-M", DialectoFirmware::TigerLake),
    ("Thunderbolt 4 integrado de Meteor Lake-P", DialectoFirmware::TigerLake),
    ("Thunderbolt 4 integrado de Lunar Lake", DialectoFirmware::Ninguno),
    ("Thunderbolt 4 integrado de Panther Lake-M", DialectoFirmware::Ninguno),
    ("Thunderbolt 4 integrado de Panther Lake-P", DialectoFirmware::Ninguno),
    ("Thunderbolt 4 integrado de Wildcat Lake", DialectoFirmware::Ninguno),
];

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorThunderbolt>, Fallo> {
    let (chip, firmware) = usize::try_from(contexto.dato)
        .ok()
        .and_then(|n| CHIPS.get(n))
        .copied()
        .ok_or_else(|| Fallo::protocolo("la regla del módulo no dice qué chip es"))?;
    nhi::arrancar(contexto, Perfil { chip: String::from(chip), intel: true, integrado: true, firmware })
}
