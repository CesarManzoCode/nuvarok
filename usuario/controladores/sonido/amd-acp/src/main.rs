//! El coprocesador de audio de AMD (ACP), la función PCI `1022:15e2`: enciende
//! y reinicia el bloque, lee del registro de patillas qué tiene conectado y
//! mueve con su DMA los micrófonos digitales (PDM) y los enlaces I²S. Los
//! códecs son módulos aparte; aquí solo se dice en qué enlace va cada uno.
//!
//! En las revisiones 7.B y 7.F el ACP solo se maneja por su DSP, con firmware
//! SOF (`dsp`, `tarjeta_dsp`). En las demás el DSP no se enciende y todo va por
//! DMA directo.

#![no_std]
#![no_main]

extern crate alloc;

mod acp;
mod anillo;
mod chip;
mod codecs;
mod dsp;
mod enlace;
mod registros;
mod sdw;
mod tarjeta;
mod tarjeta_dsp;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-amd-acp",
    familia: Sonido,
    reglas: &[Regla::pci(0x1022, 0x15e2)],
    // El DSP de 7.B y 7.F y lo que piden los códecs SoundWire que la tarjeta trae.
    firmware: &[
        "amd/sof/sof-acp7b.ri",
        "amd/sof/sof-acp7f.ri",
        "amd/sof-tplg/sof-acp7b.tplg",
        "amd/sof-tplg/sof-acp7f.tplg",
        "cs42l43.bin",
        "dsm_param.bin",
        "cirrus/cs35l5*",
        "cirrus/cs35l6*",
        "cs35l5*",
        "cs35l6*",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    Ok(Componente::Tarjeta(match contexto.identidad.revision {
        0x7b | 0x7f => Box::new(tarjeta_dsp::TarjetaDsp::nueva(contexto)?),
        _ => Box::new(tarjeta::Tarjeta::nueva(contexto)?),
    }))
}
