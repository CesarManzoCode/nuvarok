//! Los NVMe que un chip de Intel esconde del bus PCI: varios como un solo
//! controlador de almacenamiento (`Grupo`), y los que RST mete detrás de una
//! AHCI (`rst`). Los de un dominio VMD los pone el módulo `intel-vmd`.

#![no_std]

extern crate alloc;

mod grupo;
pub mod rst;

pub use grupo::{Grupo, MARCA};
