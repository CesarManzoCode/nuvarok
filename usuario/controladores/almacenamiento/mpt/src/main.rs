//! Módulo de las controladoras Fusion-MPT 1 de LSI: las SCSI paralelas
//! 53C1030/1035 y las SAS 1064, 1066, 1068 y 1078 en modo de adaptador (con o
//! sin RAID integrado).
//!
//! - `chip`: registros, reinicios, inicio y colas.
//! - `firmware`: las órdenes de administración: páginas de configuración,
//!   destinos, sucesos y tareas.
//!
//! Lo que se hace con los discos es de `lsi::Hba`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod firmware;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::reglas::Regla;
use controlador::{Contexto, Fallo};

controlador::modulo! {
    nombre: "ctl-almacenamiento-mpt",
    familia: Almacenamiento,
    reglas: &[
        // 53C1030, 1030ZC y sus variantes 53C1035.
        Regla::pci(lsi::FABRICANTE, 0x0030),
        Regla::pci(lsi::FABRICANTE, 0x0031),
        Regla::pci(lsi::FABRICANTE, 0x0032),
        Regla::pci(lsi::FABRICANTE, 0x0033),
        Regla::pci(lsi::FABRICANTE, 0x0040),
        Regla::pci(lsi::FABRICANTE, 0x0041),
        // SAS1064, 1068, 1064E, 1068E, 1066E, 1064A, 1066 y 1078.
        Regla::pci(lsi::FABRICANTE, 0x0050),
        Regla::pci(lsi::FABRICANTE, 0x0054),
        Regla::pci(lsi::FABRICANTE, 0x0056),
        Regla::pci(lsi::FABRICANTE, 0x0058),
        Regla::pci(lsi::FABRICANTE, 0x005a),
        Regla::pci(lsi::FABRICANTE, 0x005c),
        Regla::pci(lsi::FABRICANTE, 0x005e),
        Regla::pci(lsi::FABRICANTE, 0x0062),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    Ok(lsi::Hba::nuevo(chip::Mpt::abrir(contexto)?)?)
}
