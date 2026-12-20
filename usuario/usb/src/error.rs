//! Errores del servicio USB: siempre con dónde pasó y la causa completa
//! (D-035): el error del núcleo o el código de finalización del controlador
//! con su nombre.

use alloc::format;
use alloc::string::String;
use core::fmt;

use biblioteca::Error;

/// Por qué falló algo.
#[derive(Clone, Debug)]
pub enum Causa {
    /// Una llamada al núcleo devolvió un error.
    Nucleo(Error),
    /// El controlador terminó una orden o una transferencia con este código
    /// de finalización (`xhci::regs::codigo`).
    Codigo(u8),
    /// No terminó a tiempo.
    Plazo,
    /// Un descriptor o un reporte no tiene la forma esperada.
    Descriptor,
    /// El aparato se quitó (o su ranura se deshabilitó) mientras se lo atendía.
    Desconectado,
    /// El controlador dejó de responder (error del sistema, registros en unos).
    Muerto,
    /// Falta memoria DMA o un recurso del controlador.
    Recursos,
    /// Lo pedido no se puede hacer con este aparato o controlador.
    NoSoportado,
}

/// Un error con el lugar donde ocurrió.
#[derive(Clone, Debug)]
pub struct ErrorUsb {
    pub donde: String,
    pub causa: Causa,
}

impl ErrorUsb {
    pub fn nuevo(donde: impl Into<String>, causa: Causa) -> ErrorUsb {
        ErrorUsb { donde: donde.into(), causa }
    }

    pub fn nucleo(donde: impl Into<String>, error: Error) -> ErrorUsb {
        ErrorUsb::nuevo(donde, Causa::Nucleo(error))
    }

    pub fn codigo(donde: impl Into<String>, codigo: u8) -> ErrorUsb {
        ErrorUsb::nuevo(donde, Causa::Codigo(codigo))
    }

    pub fn plazo(donde: impl Into<String>) -> ErrorUsb {
        ErrorUsb::nuevo(donde, Causa::Plazo)
    }

    pub fn descriptor(donde: impl Into<String>) -> ErrorUsb {
        ErrorUsb::nuevo(donde, Causa::Descriptor)
    }

    /// Agrega contexto delante del lugar.
    pub fn en(mut self, antes: &str) -> ErrorUsb {
        self.donde = format!("{}: {}", antes, self.donde);
        self
    }

    pub fn es_desconexion(&self) -> bool {
        matches!(self.causa, Causa::Desconectado)
    }

    pub fn es_plazo(&self) -> bool {
        matches!(self.causa, Causa::Plazo)
    }

    pub fn es_muerte(&self) -> bool {
        matches!(self.causa, Causa::Muerto)
    }

    /// El código de finalización, si lo hay.
    pub fn codigo_xhci(&self) -> Option<u8> {
        match self.causa {
            Causa::Codigo(c) => Some(c),
            _ => None,
        }
    }
}

impl fmt::Display for Causa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Causa::Nucleo(e) => write!(f, "el núcleo respondió {} ({:?})", e.nombre(), e),
            Causa::Codigo(c) => write!(f, "código de finalización {} ({})", c, crate::xhci::regs::nombre_codigo(*c)),
            Causa::Plazo => f.write_str("no terminó a tiempo"),
            Causa::Descriptor => f.write_str("descriptor con forma inesperada"),
            Causa::Desconectado => f.write_str("el aparato se desconectó"),
            Causa::Muerto => f.write_str("el controlador dejó de responder"),
            Causa::Recursos => f.write_str("sin memoria DMA o sin recursos del controlador"),
            Causa::NoSoportado => f.write_str("no soportado"),
        }
    }
}

impl fmt::Display for ErrorUsb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.donde, self.causa)
    }
}

/// Convierte un error del núcleo en `ErrorUsb` diciendo qué llamada fue.
pub trait ConLugar<T> {
    fn en(self, donde: &str) -> Result<T, ErrorUsb>;
}

impl<T> ConLugar<T> for Result<T, Error> {
    fn en(self, donde: &str) -> Result<T, ErrorUsb> {
        self.map_err(|e| ErrorUsb::nucleo(donde, e))
    }
}

pub type R<T> = Result<T, ErrorUsb>;
