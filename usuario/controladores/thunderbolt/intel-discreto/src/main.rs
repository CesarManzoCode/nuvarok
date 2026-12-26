//! Módulo de los controladores Thunderbolt y USB4 de Intel en chip aparte:
//! Alpine Ridge y Titan Ridge (Thunderbolt 3), Maple Ridge (Thunderbolt 4) y
//! Barlow Ridge (Thunderbolt 5).
//!
//! Todos usan la misma interfaz (`nhi`); cambia el dialecto del firmware que
//! puede administrar las conexiones. Barlow Ridge no lo tiene: las administra
//! siempre el sistema.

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
    nombre: "ctl-thunderbolt-intel-discreto",
    familia: Thunderbolt,
    reglas: &[
        Regla::pci(INTEL, 0x1575).dato(0),
        Regla::pci(INTEL, 0x1577).dato(1),
        Regla::pci(INTEL, 0x15DD).dato(2),
        Regla::pci(INTEL, 0x15BF).dato(3),
        Regla::pci(INTEL, 0x15DC).dato(4),
        Regla::pci(INTEL, 0x15D9).dato(5),
        Regla::pci(INTEL, 0x15D2).dato(6),
        Regla::pci(INTEL, 0x15DE).dato(7),
        Regla::pci(INTEL, 0x15E8).dato(8),
        Regla::pci(INTEL, 0x15EB).dato(9),
        Regla::pci(INTEL, 0x1134).dato(10),
        Regla::pci(INTEL, 0x1137).dato(11),
        Regla::pci(INTEL, 0x5781).dato(12),
        Regla::pci(INTEL, 0x5784).dato(13),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// En el orden del `dato` de las reglas. Los que son «solo USB» no llevan
/// túneles administrados por el firmware.
const CHIPS: [(&str, DialectoFirmware); 14] = [
    ("Alpine Ridge 2C (DSL6340)", DialectoFirmware::AlpineRidge),
    ("Alpine Ridge 4C (DSL6540)", DialectoFirmware::AlpineRidge),
    ("Alpine Ridge solo USB", DialectoFirmware::Ninguno),
    ("Alpine Ridge LP (JHL6240)", DialectoFirmware::AlpineRidge),
    ("Alpine Ridge LP solo USB", DialectoFirmware::Ninguno),
    ("Alpine Ridge 2C paso C (JHL6340)", DialectoFirmware::AlpineRidge),
    ("Alpine Ridge 4C paso C (JHL6540)", DialectoFirmware::AlpineRidge),
    ("Alpine Ridge paso C solo USB", DialectoFirmware::Ninguno),
    ("Titan Ridge 2C (JHL7540)", DialectoFirmware::TitanRidge),
    ("Titan Ridge 4C (JHL7540)", DialectoFirmware::TitanRidge),
    ("Maple Ridge 2C", DialectoFirmware::MapleRidge),
    ("Maple Ridge 4C", DialectoFirmware::MapleRidge),
    ("Barlow Ridge 80/120G (JHL9580)", DialectoFirmware::Ninguno),
    ("Barlow Ridge 40G (JHL9540)", DialectoFirmware::Ninguno),
];

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorThunderbolt>, Fallo> {
    let (chip, firmware) = usize::try_from(contexto.dato)
        .ok()
        .and_then(|n| CHIPS.get(n))
        .copied()
        .ok_or_else(|| Fallo::protocolo("la regla del módulo no dice qué chip es"))?;
    nhi::arrancar(contexto, Perfil { chip: String::from(chip), intel: true, integrado: false, firmware })
}
