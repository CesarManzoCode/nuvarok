//! Lo que `sistema` le dice al escritorio por el canal `sesion::BLOQUEO`. El
//! bloqueo de la sesión lo guarda él; el escritorio solo lo pinta y, mientras
//! dura, no atiende nada.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;

use crate::codec::{Escritor, Lector};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Aviso {
    /// Bloqueada, o sigue: de quién es, cuántos caracteres de la contraseña van
    /// escritos y qué se le dice.
    Bloqueada { persona: String, puntos: u32, mensaje: String },
    /// Se abrió con la tecla de ese instante (ns): las anteriores eran de la
    /// contraseña.
    Abierta { instante_ns: u64 },
    /// Una acción del escritorio pedida por una tecla que no llega por el teclado,
    /// escrita como en `teclado.especiales`.
    Accion(String),
}

impl Aviso {
    pub fn bytes(&self) -> Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Aviso::Bloqueada { persona, puntos, mensaje } => {
                e.u32(1).texto(persona).u32(*puntos).texto(mensaje);
            }
            Aviso::Abierta { instante_ns } => {
                e.u32(2).u64(*instante_ns);
            }
            Aviso::Accion(a) => {
                e.u32(3).texto(a);
            }
        }
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<Aviso, Error> {
        let mut l = Lector(datos);
        Ok(match l.u32()? {
            1 => Aviso::Bloqueada { persona: l.texto()?, puntos: l.u32()?, mensaje: l.texto()? },
            2 => Aviso::Abierta { instante_ns: l.u64()? },
            3 => Aviso::Accion(l.texto()?),
            _ => return Err(Error::FormatoInvalido),
        })
    }
}
