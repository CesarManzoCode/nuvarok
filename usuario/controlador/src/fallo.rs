//! El error de los controladores: qué clase de fallo fue, para quien decide, y
//! el texto completo, para quien lo lee (D-035).

use alloc::format;
use alloc::string::String;
use core::fmt;

use biblioteca::Error;

/// La clase de un fallo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Causa {
    /// El aparato o el controlador no saben hacerlo, o no está escrito todavía.
    NoSoportado,
    /// El módulo le preguntó y no es de los que maneja: no es una avería.
    NoEsSuyo,
    /// El aparato ya no responde o se quitó.
    Ausente,
    /// El aparato no contestó a tiempo.
    PlazoVencido,
    /// El aparato contestó algo que no tiene sentido.
    Protocolo,
    /// El aparato rechazó la orden (en USB, `STALL`; en I²C, sin ACK).
    Rechazado,
    /// No hay lugar ahora mismo; sirve volver a intentar.
    Lleno,
    /// El aparato está quieto por una suspensión.
    Suspendido,
    /// Lo que pidió quien llama no es válido.
    Argumento,
    /// Falta un archivo de firmware.
    FaltaFirmware,
    /// Falló una llamada al núcleo.
    Sistema(Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fallo {
    pub causa: Causa,
    pub texto: String,
}

impl Fallo {
    pub fn nuevo(causa: Causa, texto: impl Into<String>) -> Fallo {
        Fallo { causa, texto: texto.into() }
    }

    /// Una llamada al núcleo que falló.
    pub fn sistema(que: &str, e: Error) -> Fallo {
        Fallo { causa: Causa::Sistema(e), texto: format!("{}: {} ({:?})", que, e.nombre(), e) }
    }

    /// Algo que este controlador o este aparato no hacen.
    pub fn no_soportado(que: &str) -> Fallo {
        Fallo::nuevo(Causa::NoSoportado, format!("{}: no está soportado", que))
    }

    pub fn ausente(que: &str) -> Fallo {
        Fallo::nuevo(Causa::Ausente, format!("{}: el aparato ya no responde", que))
    }

    pub fn plazo(que: &str) -> Fallo {
        Fallo::nuevo(Causa::PlazoVencido, format!("{}: el aparato no contestó a tiempo", que))
    }

    pub fn protocolo(texto: impl Into<String>) -> Fallo {
        Fallo::nuevo(Causa::Protocolo, texto)
    }

    /// Antepone dónde pasó.
    pub fn en(mut self, donde: &str) -> Fallo {
        self.texto = format!("{}: {}", donde, self.texto);
        self
    }

    /// El error del núcleo más parecido, para contestar por un canal.
    pub fn error(&self) -> Error {
        match self.causa {
            Causa::NoSoportado | Causa::NoEsSuyo => Error::NoSoportado,
            Causa::Ausente | Causa::FaltaFirmware => Error::NoEncontrado,
            Causa::PlazoVencido => Error::PlazoVencido,
            Causa::Protocolo | Causa::Rechazado => Error::FormatoInvalido,
            Causa::Lleno => Error::DebeEsperar,
            Causa::Suspendido => Error::EstadoIncorrecto,
            Causa::Argumento => Error::ArgumentoInvalido,
            Causa::Sistema(e) => e,
        }
    }
}

impl fmt::Display for Fallo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.texto)
    }
}

/// Un `String` como error de un paso propio del controlador.
impl From<String> for Fallo {
    fn from(texto: String) -> Fallo {
        Fallo::nuevo(Causa::Protocolo, texto)
    }
}

/// `.con("qué se hacía")?` sobre el resultado de una llamada al núcleo.
pub trait Con<T> {
    fn con(self, que: &str) -> Result<T, Fallo>;
}

impl<T> Con<T> for Result<T, Error> {
    fn con(self, que: &str) -> Result<T, Fallo> {
        self.map_err(|e| Fallo::sistema(que, e))
    }
}

impl<T> Con<T> for Result<T, Fallo> {
    fn con(self, que: &str) -> Result<T, Fallo> {
        self.map_err(|e| e.en(que))
    }
}
