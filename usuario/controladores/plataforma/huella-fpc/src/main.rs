//! Lectores de huella de FPC que comparan en el chip (`chip.rs`).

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

const fn r(producto: u16) -> Regla {
    Regla::usb(0x10a5, producto)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-fpc",
    familia: Plataforma,
    reglas: &[
        r(0xffe0), r(0xa305), r(0xa306), r(0xda04), r(0xd805), r(0xd205), r(0x9524), r(0x9544), r(0xc844), r(0x9b24),
    ],
    firmware: &[],
    iniciar: iniciar,
}
