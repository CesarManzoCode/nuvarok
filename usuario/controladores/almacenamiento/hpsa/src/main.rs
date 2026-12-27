//! Módulo de los HPE Smart Array con interfaz CISS (P2xx a P8xx y sus
//! antecesores P400, P600 y P800), H2xx y los SmartHBA que la conservan.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod cfg;
mod topologia;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-hpsa",
    familia: Almacenamiento,
    reglas: &[
        // Gen6 a Gen9: P2xx, P4xx, P7xx, P8xx, H2xx.
        Regla::pci(0x103c, 0x323a),
        Regla::pci(0x103c, 0x323b),
        Regla::pci(0x103c, 0x323c),
        Regla::pci(0x103c, 0x3239),
        Regla::pci(0x103c, 0x333f),
        // P400, P600, P800 y E200/E500.
        Regla::pci(0x103c, 0x3220),
        Regla::pci(0x103c, 0x3230),
        Regla::pci(0x103c, 0x3238),
        // SmartHBA de Adaptec con firmware CISS.
        Regla::pci(0x9005, 0x0290).subsistema(0x9005, 0x0580),
        Regla::pci(0x9005, 0x0290).subsistema(0x9005, 0x0581),
        Regla::pci(0x9005, 0x0290).subsistema(0x9005, 0x0582),
        Regla::pci(0x9005, 0x0290).subsistema(0x9005, 0x0583),
        Regla::pci(0x9005, 0x0290).subsistema(0x9005, 0x0584),
        Regla::pci(0x9005, 0x0290).subsistema(0x9005, 0x0585),
        // Arreglos P1224 y P1228.
        Regla::pci(0x1590, 0x0075),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let a = adaptador::Hpsa::iniciar(aparato.pci()?, avisos, &mut diario)?;
    Ok(Box::new(hba::Controlador::nuevo(a, diario)?))
}
