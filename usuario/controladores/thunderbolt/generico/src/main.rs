//! Módulo de cualquier anfitrión USB4 que siga la especificación (clase PCI
//! 0C0340): los de AMD desde Rembrandt, el ASM4242 de ASMedia y los que vengan.
//!
//! No tienen firmware que administre las conexiones ni energía propia que
//! manejar: basta la interfaz común (`nhi`). Los de Intel tienen módulo propio,
//! que gana por reconocer el chip exacto.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::familias::thunderbolt::{ControladorThunderbolt, DialectoFirmware, Thunderbolt};
use controlador::reglas::campo;
use controlador::{Contexto, Fallo, Regla};
use nhi::Perfil;

const AMD: u16 = 0x1022;
const ASMEDIA: u16 = 0x1B21;
const INTEL: u32 = 0x8086;

/// De quién es, en el `dato` de las reglas.
mod marca {
    pub const OTRA: u64 = 0;
    pub const AMD: u64 = 1;
    pub const ASMEDIA: u64 = 2;
}

controlador::modulo! {
    nombre: "ctl-thunderbolt-generico",
    familia: Thunderbolt,
    reglas: &[
        Regla::pci_clase(0x0C, 0x03, 0x40).dato(marca::OTRA),
        Regla::pci(ASMEDIA, 0x2425).dato(marca::ASMEDIA),
        Regla::pci(AMD, 0x162E).dato(marca::AMD),
        Regla::pci(AMD, 0x162F).dato(marca::AMD),
        Regla::pci(AMD, 0x1668).dato(marca::AMD),
        Regla::pci(AMD, 0x1669).dato(marca::AMD),
        Regla::pci(AMD, 0x15C4).dato(marca::AMD),
        Regla::pci(AMD, 0x15C5).dato(marca::AMD),
        Regla::pci(AMD, 0x151C).dato(marca::AMD),
        Regla::pci(AMD, 0x151D).dato(marca::AMD),
        Regla::pci(AMD, 0x158D).dato(marca::AMD),
        Regla::pci(AMD, 0x158E).dato(marca::AMD),
        Regla::pci(AMD, 0x1120).dato(marca::AMD),
        Regla::pci(AMD, 0x1121).dato(marca::AMD),
        Regla::pci(AMD, 0x113B).dato(marca::AMD),
        Regla::pci(AMD, 0x113C).dato(marca::AMD),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorThunderbolt>, Fallo> {
    let (chip, intel) = match contexto.dato {
        marca::AMD => (String::from("USB4 de AMD"), false),
        marca::ASMEDIA => (String::from("ASMedia ASM4242"), false),
        // Uno de Intel que su módulo todavía no conoce: limpia los avisos a su modo.
        _ if contexto.identidad.valores[campo::pci::FABRICANTE] == INTEL => {
            (format!("anfitrión USB4 de Intel sin nombre ({})", contexto.identidad.describir()), true)
        }
        _ => (format!("anfitrión USB4 ({})", contexto.identidad.describir()), false),
    };
    nhi::arrancar(contexto, Perfil { chip, intel, integrado: false, firmware: DialectoFirmware::Ninguno })
}
