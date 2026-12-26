//! Lo que ve de este controlador el módulo de un códec (`CodecHda`): sus
//! verbos y sus respuestas no solicitadas.

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::buses::hda::CodecHda;
use controlador::{Avisos, Fallo};
use nv::sinc::Mutex;

use crate::controlador_hda::Controlador;

pub struct Enlace {
    pub ctl: Arc<Mutex<Controlador>>,
    pub direccion: u8,
    pub identificador: u32,
    pub subsistema: u32,
    pub subsistema_controlador: (u16, u16),
    pub revision: u32,
}

impl CodecHda for Enlace {
    fn direccion(&self) -> u8 {
        self.direccion
    }

    fn identificador(&self) -> u32 {
        self.identificador
    }

    fn subsistema(&self) -> u32 {
        self.subsistema
    }

    fn subsistema_controlador(&self) -> (u16, u16) {
        self.subsistema_controlador
    }

    fn revision(&self) -> u32 {
        self.revision
    }

    fn verbo(&self, nodo: u8, verbo: u16, dato: u8) -> Result<u32, Fallo> {
        self.ctl.tomar().v12(self.direccion, u16::from(nodo), u32::from(verbo), u32::from(dato))
    }

    fn verbo_largo(&self, nodo: u8, verbo: u8, dato: u16) -> Result<u32, Fallo> {
        self.ctl.tomar().v4(self.direccion, u16::from(nodo), u32::from(verbo), u32::from(dato))
    }

    fn avisar_espontaneas(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let copia = avisos.duplicar()?;
        self.ctl.tomar().oir(self.direccion, copia, aviso);
        Ok(())
    }
}
