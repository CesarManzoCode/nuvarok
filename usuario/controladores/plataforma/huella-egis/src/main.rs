//! Lectores de huella de Egis (LighTuning): los que comparan en el chip
//! (`chip.rs`, con el ETU905) y los de deslizamiento 0570 y 0571, que dan la imagen
//! (`imagen.rs`), y el ES603 (`es603.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod es603;
mod imagen;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use lector_huella::{EnEquipo, iniciar as iniciar_lector};

/// `dato`: banderas de los que comparan en el chip, o `IMAGEN`.
pub const IMAGEN: u64 = 1;
/// La orden de comprobación de los modelos nuevos.
pub const COMPROBACION_2: u64 = 2;
pub const VEINTE_TOMAS: u64 = 4;
const ES603: u64 = 8;
/// El ETU905: compara en el chip con la misma trama y otro registro.
pub const ETU905: u64 = 16;

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    if contexto.dato & ES603 != 0 {
        iniciar_lector(contexto, |_, _| Ok(EnEquipo(es603::Es603::default())))
    } else if contexto.dato & IMAGEN != 0 {
        iniciar_lector(contexto, |_, _| Ok(EnEquipo(imagen::Imagenes::default())))
    } else {
        iniciar_lector(contexto, |_, dato| Ok(chip::Chip::nuevo(dato)))
    }
}

const fn r(producto: u16, dato: u64) -> Regla {
    Regla::usb(0x1c7a, producto).dato(dato)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-egis",
    familia: Plataforma,
    reglas: &[
        r(0x0570, IMAGEN), r(0x0571, IMAGEN),
        r(0x0582, 0), r(0x0583, 0), r(0x0584, VEINTE_TOMAS), r(0x0586, VEINTE_TOMAS), r(0x0587, VEINTE_TOMAS),
        r(0x0588, VEINTE_TOMAS), r(0x05a1, COMPROBACION_2), r(0x0603, ES603),
        r(0x05ae, ETU905), r(0x9201, ETU905),
    ],
    firmware: &[],
    iniciar: iniciar,
}
