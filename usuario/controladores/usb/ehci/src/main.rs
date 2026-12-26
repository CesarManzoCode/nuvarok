//! Módulo de los anfitriones EHCI (USB 2.0, alta velocidad). El chip está en
//! `control.rs` y sus puertos en `puertos.rs`; las colas (`colas.rs`), lo
//! isócrono (`iso.rs`) y los dos horarios (`agenda.rs`). La especificación es
//! EHCI 1.0.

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
    nombre: "ctl-usb-ehci",
    familia: Usb,
    reglas: &[Regla::pci_clase(0x0c, 0x03, 0x20)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn AnfitrionUsb>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = control::Ehci::iniciar(aparato.pci()?, avisos, diario)?;
    Ok(Box::new(Anfitrion::nuevo(chip)))
}
