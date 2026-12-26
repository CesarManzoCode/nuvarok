//! Broadcom NetXtreme II de 10 Gbit (BCM57710 a 57840): reconoce la tarjeta y
//! dice que todavía no la maneja, para que el fallo se vea con su nombre.

#![no_std]
#![no_main]

extern crate alloc;

// El intérprete del microcódigo, primera capa del controlador; aún sin quien lo use.
#[allow(dead_code)]
mod microcodigo;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::red::{ControladorRed, Red};
use controlador::{Contexto, Fallo, Regla};

const fn r(d: u16) -> Regla {
    Regla::pci(0x14e4, d)
}

controlador::modulo! {
    nombre: "ctl-red-bnx2x",
    familia: Red,
    reglas: &[
        r(0x164e), r(0x164f), r(0x1650), r(0x1662), r(0x1663), r(0x166f), r(0x168a), r(0x168d), r(0x168e), r(0x16a1),
        r(0x16a2), r(0x16a4), r(0x16a5), r(0x16a9), r(0x16ad), r(0x16ae), r(0x16af),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let aparato = contexto.aparato.pci()?;
    let id = aparato.config_leer(2, 2).map_err(|e| Fallo::sistema("leer el identificador", e))?;
    Err(Fallo::no_soportado(&format!("el Ethernet Broadcom de 10 Gbit {:#06x} (familia BCM577xx/578xx)", id)))
}
