//! Lectores de huella de ELAN: los que comparan en el chip (`chip.rs`) y los de
//! deslizamiento que dan la imagen, por USB (`imagen.rs`) o por SPI (`spi.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod imagen;
mod spi;
mod tablas;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use lector_huella::{EnEquipo, iniciar as iniciar_lector};

/// `dato`: en el byte 0, si compara en el chip; en el 1, las tomas (chip) o la
/// variante (imagen).
const CHIP: u64 = 0;
const IMAGEN: u64 = 1;
const SPI: u64 = 2;

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    if contexto.dato & 0xff == CHIP {
        iniciar_lector(contexto, |_, dato| Ok(chip::Chip::nuevo((dato >> 8) as u8)))
    } else if contexto.dato & 0xff == SPI {
        iniciar_lector(contexto, |_, _| Ok(EnEquipo(spi::ElanSpi::default())))
    } else {
        iniciar_lector(contexto, |_, dato| Ok(EnEquipo(imagen::Imagenes::nuevo((dato >> 8) as u8))))
    }
}

const fn c(producto: u16, tomas: u64) -> Regla {
    Regla::usb(0x04f3, producto).dato(CHIP | tomas << 8)
}

const fn i(producto: u16, variante: u8) -> Regla {
    Regla::usb(0x04f3, producto).dato(IMAGEN | (variante as u64) << 8)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-elan",
    familia: Plataforma,
    reglas: &[
        c(0x0c7d, 9), c(0x0c7e, 9), c(0x0c82, 9), c(0x0c88, 9), c(0x0c8c, 11), c(0x0c8d, 17), c(0x0c98, 9), c(0x0c99, 14),
        c(0x0c9c, 9), c(0x0c9d, 9), c(0x0c9f, 9), c(0x0ca3, 9), c(0x0ca7, 9), c(0x0ca8, 9), c(0x0cb0, 9), c(0x0cb2, 9),
        c(0x0cb5, 9), c(0x0cb6, 9),
        i(0x0903, imagen::COMUN), i(0x0907, imagen::V0907), i(0x0c01, 0), i(0x0c02, 0), i(0x0c03, imagen::V0C03), i(0x0c04, 0),
        i(0x0c05, 0), i(0x0c06, 0), i(0x0c07, 0), i(0x0c08, 0), i(0x0c09, 0), i(0x0c0a, 0), i(0x0c0b, 0), i(0x0c0c, 0),
        i(0x0c0d, 0), i(0x0c0e, 0), i(0x0c0f, 0), i(0x0c10, 0), i(0x0c11, 0), i(0x0c12, 0), i(0x0c13, 0), i(0x0c14, 0),
        i(0x0c15, 0), i(0x0c16, 0), i(0x0c17, 0), i(0x0c18, 0), i(0x0c19, 0), i(0x0c1a, 0), i(0x0c1b, 0), i(0x0c1c, 0),
        i(0x0c1d, 0), i(0x0c1e, 0), i(0x0c1f, 0), i(0x0c20, 0), i(0x0c21, 0), i(0x0c22, 0), i(0x0c23, 0), i(0x0c24, 0),
        i(0x0c25, 0), i(0x0c26, 0), i(0x0c27, 0), i(0x0c28, 0), i(0x0c29, 0), i(0x0c2a, 0), i(0x0c2b, 0), i(0x0c2c, 0),
        i(0x0c2d, 0), i(0x0c2e, 0), i(0x0c2f, 0), i(0x0c30, 0), i(0x0c31, 0), i(0x0c32, 0), i(0x0c33, 0), i(0x0c3d, 0),
        i(0x0c42, imagen::V0C42), i(0x0c4b, 0), i(0x0c4d, 0), i(0x0c4f, 0), i(0x0c58, imagen::V0C58), i(0x0c63, 0),
        i(0x0c6e, 0),
        Regla::acpi("ELAN7001").dato(SPI), Regla::acpi("ELAN70A1").dato(SPI),
    ],
    firmware: &[],
    iniciar: iniciar,
}
