//! Controladora virtio-scsi (virtio 1.3, sección 5.6): los discos, ópticas y
//! demás unidades SCSI que presente el anfitrión. Los datos, en I-084.
//! Declaración: `docs/declaraciones/ctl-almacenamiento-virtio-scsi.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-virtio-scsi",
    familia: Almacenamiento,
    reglas: &[Regla::virtio(8)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let adaptador = adaptador::Virtio::abrir(aparato.virtio()?, avisos)?;
    Ok(Box::new(hba::Controlador::nuevo(adaptador, diario)?))
}
