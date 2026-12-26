//! El controlador de HD Audio (High Definition Audio 1.0a), de cualquier
//! fabricante: registros, CORB y RIRB, interrupción y flujos con DMA. Cada
//! códec del enlace lo publica como hijo; a los que no tienen módulo propio les
//! pone el códec genérico (`codec-hda`).

#![no_std]
#![no_main]

extern crate alloc;

mod controlador_hda;
mod enlace;
mod flujo;
mod memoria_dma;
mod rarezas;
mod registros;
mod tarjeta;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-hda",
    familia: Sonido,
    reglas: &[Regla::pci_subclase(0x04, 0x03)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    Ok(Componente::Tarjeta(Box::new(tarjeta::Tarjeta::nueva(contexto)?)))
}
