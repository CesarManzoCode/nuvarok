//! Un fallo del manejador: el error del núcleo (o `Hardware` si lo dio el
//! aparato) y la causa completa, con los valores que la explican.

use alloc::format;
use alloc::string::String;
use core::fmt;

use biblioteca::Error;

#[derive(Debug, Clone)]
pub struct Fallo {
    pub error: Error,
    pub texto: String,
}

impl Fallo {
    pub fn nuevo(error: Error, texto: impl Into<String>) -> Fallo {
        Fallo { error, texto: texto.into() }
    }

    /// Lo que el aparato dejó de hacer.
    pub fn hardware(texto: impl Into<String>) -> Fallo {
        Fallo::nuevo(Error::Hardware, texto)
    }

    /// Agrega el paso que falló antes del texto.
    pub fn en(self, que: &str) -> Fallo {
        Fallo { error: self.error, texto: format!("{}: {}", que, self.texto) }
    }
}

impl fmt::Display for Fallo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{:?} ({})]", self.texto, self.error, self.error.nombre())
    }
}

/// Agrega el nombre de la llamada a un error del núcleo.
pub trait Con<T> {
    fn con(self, que: &str) -> Result<T, Fallo>;
}

impl<T> Con<T> for Result<T, Error> {
    fn con(self, que: &str) -> Result<T, Fallo> {
        self.map_err(|e| Fallo::nuevo(e, que))
    }
}
