//! El coprocesador de audio de AMD (ACP), la función PCI `1022:15e2`: enciende
//! y reinicia el bloque, lee del registro de patillas qué tiene conectado y
//! mueve con su DMA los micrófonos digitales (PDM) y los enlaces I²S. Los
//! códecs son módulos aparte; aquí solo se dice en qué enlace va cada uno.
//!
//! El DSP del ACP no se enciende: todo lo de aquí va por DMA directo.

#![no_std]
#![no_main]

extern crate alloc;

mod acp;
mod anillo;
mod chip;
mod codecs;
mod enlace;
mod registros;
mod sdw;
mod tarjeta;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-amd-acp",
    familia: Sonido,
    reglas: &[Regla::pci(0x1022, 0x15e2)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    Ok(Componente::Tarjeta(Box::new(tarjeta::Tarjeta::nueva(contexto)?)))
}
