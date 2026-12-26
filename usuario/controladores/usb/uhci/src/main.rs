//! Módulo de los anfitriones UHCI (USB 1.1 de Intel y VIA). El chip está en
//! `control.rs` y sus puertos raíz en `puertos.rs`; el horario en `agenda.rs`,
//! las colas de control, bulk e interrupción en `colas.rs` y los isócronos en
//! `iso.rs`. La especificación es UHCI 1.1.

#![no_std]
#![no_main]

extern crate alloc;

mod agenda;
mod colas;
mod control;
mod iso;
mod puertos;
mod regs;

use alloc::boxed::Box;

use controlador::familias::usb::{AnfitrionUsb, Usb};
use controlador::{Contexto, Fallo, Regla};
use usb_anfitrion::Anfitrion;

controlador::modulo! {
    nombre: "ctl-usb-uhci",
    familia: Usb,
    reglas: &[Regla::pci_clase(0x0c, 0x03, 0x00)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn AnfitrionUsb>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = control::Uhci::iniciar(aparato.pci()?, avisos, diario)?;
    Ok(Box::new(Anfitrion::nuevo(chip)))
}
