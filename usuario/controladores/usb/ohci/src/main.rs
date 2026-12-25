//! Módulo de los anfitriones OHCI (USB 1.1). El chip está en `control.rs` y sus
//! puertos raíz en `puertos.rs`; las listas en `agenda.rs`, los descriptores de
//! control, bulk e interrupción en `colas.rs` y los isócronos en `iso.rs`. La
//! especificación es OHCI 1.0a.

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
    nombre: "ctl-usb-ohci",
    familia: Usb,
    reglas: &[Regla::pci_clase(0x0c, 0x03, 0x10)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn AnfitrionUsb>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = control::Ohci::iniciar(aparato.pci()?, avisos, diario)?;
    Ok(Box::new(Anfitrion::nuevo(chip)))
}
