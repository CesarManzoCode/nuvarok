//! Lectores de huella de FocalTech que comparan en el chip (`chip.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod chip;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use lector_huella::iniciar as iniciar_lector;

/// El que admite una sola identidad de usuario.
pub const UNA_IDENTIDAD: u64 = 1;

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, dato| Ok(chip::Chip::nuevo(dato)))
}

const fn r(producto: u16) -> Regla {
    Regla::usb(0x2808, producto)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-focaltech",
    familia: Plataforma,
    reglas: &[
        r(0x9e48), r(0xd979), r(0xa27a), r(0xa959), r(0xa99a), r(0xa57a), r(0xa78a), r(0xa97a), r(0x1579), r(0x077a),
        r(0x079a), r(0x5158), r(0x6553).dato(UNA_IDENTIDAD),
    ],
    firmware: &[],
    iniciar: iniciar,
}
