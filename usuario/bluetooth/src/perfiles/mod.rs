//! Los perfiles que corren dentro del servicio.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::perfil::Perfil;

pub mod bateria;

pub fn todos() -> Vec<Box<dyn Perfil>> {
    Vec::from([Box::new(bateria::Bateria::default()) as Box<dyn Perfil>])
}
