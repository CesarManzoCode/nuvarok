//! Los perfiles que corren dentro del servicio.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::perfil::Perfil;

pub mod audio;
pub mod bateria;
pub mod hid;
pub mod identidad;
pub mod le_audio;
pub mod objetos;
pub mod pan;
pub mod registros;

pub fn todos() -> Vec<Box<dyn Perfil>> {
    Vec::from([
        Box::new(identidad::Identidad) as Box<dyn Perfil>,
        Box::new(bateria::Bateria::default()),
        Box::new(hid::Hid::default()),
        Box::new(audio::Audio::default()),
        Box::new(le_audio::LeAudio::default()),
        Box::new(objetos::Objetos::default()),
        Box::new(pan::Pan::default()),
    ])
}
