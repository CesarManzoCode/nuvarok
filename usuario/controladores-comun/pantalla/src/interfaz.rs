//! Los tipos que usan las tablas y los monitores: el modo y el sonido son los
//! de la familia `video`; `Falla` es el error de lo que solo mira bytes.

use alloc::string::String;
use core::fmt;

use controlador::{Causa, Fallo};

pub use controlador::familias::video::{AudioMonitor, Modo};

/// Un fallo con toda su causa en texto (D-035).
#[derive(Clone, Debug)]
pub struct Falla {
    pub texto: String,
}

impl Falla {
    pub fn nueva(texto: impl Into<String>) -> Falla {
        Falla { texto: texto.into() }
    }
}

impl fmt::Display for Falla {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.texto)
    }
}

impl From<Falla> for Fallo {
    fn from(f: Falla) -> Fallo {
        Fallo::nuevo(Causa::Sistema(biblioteca::Error::Hardware), f.texto)
    }
}

impl From<Fallo> for Falla {
    fn from(f: Fallo) -> Falla {
        Falla { texto: f.texto }
    }
}

pub type R<T> = Result<T, Falla>;
