//! El controlador de HD Audio (High Definition Audio 1.0a) que comparten los
//! módulos que lo manejan: registros, CORB y RIRB, interrupción, flujos con DMA
//! y lo que ve de él el módulo de un códec. La tarjeta la pone cada módulo.

#![no_std]

extern crate alloc;

pub mod codecs;
pub mod controlador_hda;
pub mod enlace;
pub mod flujo;
pub mod memoria_dma;
pub mod rarezas;
pub mod registros;
