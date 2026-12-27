//! Los verbos de un códec a través de `CodecHda`, y los errores de este crate.

use alloc::boxed::Box;
use alloc::string::String;

use biblioteca::Error;
use controlador::buses::hda::CodecHda;
use controlador::fallo::{Causa, Fallo};

/// Lo que el aparato dejó de hacer.
pub fn hardware(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Causa::Sistema(Error::Hardware), texto)
}

pub struct Bus {
    pub hda: Box<dyn CodecHda>,
}

impl Bus {
    pub fn direccion(&self) -> u8 {
        self.hda.direccion()
    }

    /// Verbo de 12 bits con dato de 8.
    pub fn v12(&self, nid: u16, id: u32, dato: u32) -> Result<u32, Fallo> {
        self.hda.verbo(nid as u8, id as u16, dato as u8)
    }

    /// Verbo de 4 bits con dato de 16.
    pub fn v4(&self, nid: u16, id: u32, dato: u32) -> Result<u32, Fallo> {
        self.hda.verbo_largo(nid as u8, id as u8, dato as u16)
    }

    pub fn parametro(&self, nid: u16, parametro: u32) -> Result<u32, Fallo> {
        self.v12(nid, crate::verbos::V_PARAMETRO, parametro)
    }
}
