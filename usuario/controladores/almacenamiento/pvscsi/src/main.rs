//! El SCSI paravirtual de VMware (PVSCSI, 15ad:07c0): anillos de pedidos,
//! respuestas y avisos en memoria. Los datos del protocolo, en I-084.
//! Declaración: `docs/declaraciones/ctl-almacenamiento-pvscsi.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-pvscsi",
    familia: Almacenamiento,
    reglas: &[Regla::pci(0x15ad, 0x07c0)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let adaptador = adaptador::Pvscsi::abrir(aparato.pci()?, avisos)?;
    Ok(Box::new(hba::Controlador::nuevo(adaptador, diario)?))
}
