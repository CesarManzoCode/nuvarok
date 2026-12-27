//! Lectores de huella de Realtek que comparan en el chip (`chip.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod chip;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use lector_huella::iniciar as iniciar_lector;

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, _| Ok(chip::Chip::default()))
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-realtek",
    familia: Plataforma,
    reglas: &[Regla::usb(0x0bda, 0x5813), Regla::usb(0x0bda, 0x5816), Regla::usb(0x2541, 0xfa03), Regla::usb(0x3274, 0x9003)],
    firmware: &[],
    iniciar: iniciar,
}
