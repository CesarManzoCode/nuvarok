//! Los discos de Hyper-V (storvsc): las controladoras SCSI e IDE sintéticas del
//! VMBus. Los datos del protocolo, en I-084. Declaración:
//! `docs/declaraciones/ctl-almacenamiento-hv-storvsc.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

/// ba6163d9-04a1-4d29-b605-72e2ffb1dc7f, en el orden de memoria.
const SCSI: [u8; 16] = [0xd9, 0x63, 0x61, 0xba, 0xa1, 0x04, 0x29, 0x4d, 0xb6, 0x05, 0x72, 0xe2, 0xff, 0xb1, 0xdc, 0x7f];
/// 32412632-86cb-44a2-9b5c-50d1417354f5.
const IDE: [u8; 16] = [0x32, 0x26, 0x41, 0x32, 0xcb, 0x86, 0xa2, 0x44, 0x9b, 0x5c, 0x50, 0xd1, 0x41, 0x73, 0x54, 0xf5];

controlador::modulo! {
    nombre: "ctl-almacenamiento-hv-storvsc",
    familia: Almacenamiento,
    reglas: &[Regla::vmbus(SCSI), Regla::vmbus(IDE)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let canal = aparato.vmbus()?;
    let de_ide = canal.tipo() == IDE;
    let adaptador = adaptador::Storvsc::abrir(canal, avisos, de_ide)?;
    Ok(Box::new(hba::Controlador::nuevo(adaptador, diario)?))
}
