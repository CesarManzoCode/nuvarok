//! Chips que se reconocen pero no se encienden porque les falta un dato de la
//! placa que el firmware de la máquina no entrega por aquí.

use alloc::string::String;

use controlador::familias::sonido::Enlace;
use controlador::Fallo;

use crate::acceso::Acceso;
use crate::chip::{Chip, DefPunto, Entorno};

/// El CS35L41 necesita saber cómo está hecho su elevador de tensión (bobina,
/// condensador y corriente, o elevador externo): encenderlo suponiéndolo puede
/// dañar el altavoz.
pub struct SinPlaca {
    pub nombre: &'static str,
    pub falta: &'static str,
}

impl Chip for SinPlaca {
    fn nombre(&self) -> String {
        String::from(self.nombre)
    }

    fn puntos(&self) -> &[DefPunto] {
        &[]
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn arrancar(&mut self, _a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
        Err(Fallo::no_soportado(self.falta))
    }

    fn configurar(&mut self, _a: &Acceso, _punto: usize, _enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
        Err(Fallo::no_soportado(self.falta))
    }

    fn activar(&mut self, _a: &Acceso, _punto: usize, _si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        Err(Fallo::no_soportado(self.falta))
    }

    fn volumen(&mut self, _a: &Acceso, _punto: usize, _volumen: u32, _silencio: bool) -> Result<Option<i32>, Fallo> {
        Ok(None)
    }
}
