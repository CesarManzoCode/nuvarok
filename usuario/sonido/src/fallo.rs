//! Un fallo del servicio: el error del núcleo (o `Hardware` si lo dio el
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

/// Lo que dice un controlador.
impl From<controlador::fallo::Fallo> for Fallo {
    fn from(f: controlador::fallo::Fallo) -> Fallo {
        Fallo { error: f.error(), texto: f.texto }
    }
}
