//! La controladora SCSI BusLogic MultiMaster (BT-958, 104b:1040) que emulan
//! VMware y VirtualBox. Los datos del protocolo, en I-084. Declaración:
//! `docs/declaraciones/ctl-almacenamiento-buslogic.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-buslogic",
    familia: Almacenamiento,
    reglas: &[Regla::pci(0x104b, 0x1040), Regla::pci(0x104b, 0x0140)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let adaptador = adaptador::BusLogic::abrir(aparato.pci()?, avisos)?;
    Ok(Box::new(hba::Controlador::nuevo(adaptador, diario)?))
}
