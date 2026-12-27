//! Módulo de los HBA SAS de PMC-Sierra y Microchip 8001 a 8077 (y los Adaptec y
//! ATTO que llevan esos chips).

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod mpi;
mod registros;
mod reinicio;
mod sas;
mod sat;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::reglas::campo::pci as campo;
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-pm80xx",
    familia: Almacenamiento,
    reglas: &[
        Regla::pci(0x11f8, 0x8001),
        Regla::pci(0x11f8, 0x8006),
        Regla::pci(0x11f8, 0x8008),
        Regla::pci(0x11f8, 0x8009),
        Regla::pci(0x11f8, 0x8018),
        Regla::pci(0x11f8, 0x8019),
        Regla::pci(0x11f8, 0x8074),
        Regla::pci(0x11f8, 0x8076),
        Regla::pci(0x11f8, 0x8077),
        Regla::pci(0x9005, 0x8001),
        Regla::pci(0x9005, 0x8006),
        Regla::pci(0x9005, 0x8008),
        Regla::pci(0x9005, 0x8009),
        Regla::pci(0x9005, 0x8018),
        Regla::pci(0x9005, 0x8019),
        Regla::pci(0x9005, 0x8074),
        Regla::pci(0x9005, 0x8076),
        Regla::pci(0x9005, 0x8077),
        Regla::pci(0x9005, 0x8081),
        Regla::pci(0x9005, 0x8088),
        Regla::pci(0x9005, 0x8089),
        // ATTO.
        Regla::pci(0x117c, 0x0042),
        Regla::pci(0x117c, 0x8070),
        Regla::pci(0x117c, 0x8072),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, identidad, avisos, mut diario, .. } = contexto;
    let v = &identidad.valores;
    let tarjeta = registros::Tarjeta::de(v[campo::FABRICANTE] as u16, v[campo::APARATO] as u16, v[campo::SUBSISTEMA] as u16);
    let a = adaptador::Pm80xx::iniciar(aparato.pci()?, avisos, tarjeta, &mut diario)?;
    Ok(Box::new(hba::Controlador::nuevo(a, diario)?))
}
