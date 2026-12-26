//! Errores del servicio USB: siempre con dónde pasó y la causa completa
//! (D-035): el error del núcleo o el código de finalización del controlador
//! con su nombre.

use alloc::format;
use alloc::string::String;
use core::fmt;

use biblioteca::Error;
use controlador::familias::usb::Fin;
use controlador::{Causa as CausaFallo, Fallo};

/// Por qué falló algo.
#[derive(Clone, Debug)]
pub enum Causa {
    /// Una llamada al núcleo devolvió un error.
    Nucleo(Error),
    /// El controlador terminó una orden o una transferencia con este código
    /// de finalización (`xhci::regs::codigo`).
    Codigo(u8),
    /// Una transferencia terminó mal; con el código del controlador.
    Transferencia(Fin, u32),
    /// Lo que contestó el anfitrión (`controlador::familias::usb`).
    Anfitrion(Fallo),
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

    /// El aparato rechazó la transferencia (`STALL`).
    pub fn es_rechazo(&self) -> bool {
        matches!(self.causa, Causa::Transferencia(Fin::Rechazo, _))
    }

    /// Un fallo del anfitrión, con su causa si es de las que cambian lo que se hace.
    pub fn de_fallo(donde: &str, f: Fallo) -> ErrorUsb {
        let causa = match f.causa {
            CausaFallo::Ausente => Causa::Desconectado,
            CausaFallo::PlazoVencido => Causa::Plazo,
            _ => return ErrorUsb::nuevo(donde, Causa::Anfitrion(f)),
        };
        ErrorUsb::nuevo(format!("{}: {}", donde, f), causa)
    }
}

impl fmt::Display for Causa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Causa::Nucleo(e) => write!(f, "el núcleo respondió {} ({:?})", e.nombre(), e),
            Causa::Codigo(c) => write!(f, "código de finalización {} ({})", c, crate::xhci::regs::nombre_codigo(*c)),
            Causa::Transferencia(fin, c) => write!(f, "{} (código {})", fin.texto(), c),
            Causa::Anfitrion(fallo) => write!(f, "{}", fallo),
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

impl From<ErrorUsb> for Fallo {
    fn from(e: ErrorUsb) -> Fallo {
        use crate::xhci::regs::codigo;
        let causa = match &e.causa {
            Causa::Nucleo(n) => CausaFallo::Sistema(*n),
            // Sin recursos, sin ancho de banda o sin ranuras: con menos cosas abiertas cabría.
            Causa::Codigo(codigo::SIN_RECURSOS | codigo::ANCHO_BANDA | codigo::SIN_RANURAS | codigo::ANCHO_BANDA_SECUNDARIO) => CausaFallo::Lleno,
            Causa::Codigo(_) | Causa::Descriptor => CausaFallo::Protocolo,
            Causa::Transferencia(Fin::Rechazo, _) => CausaFallo::Rechazado,
            Causa::Transferencia(..) => CausaFallo::Protocolo,
            Causa::Anfitrion(f) => f.causa,
            Causa::Plazo => CausaFallo::PlazoVencido,
            Causa::Desconectado | Causa::Muerto => CausaFallo::Ausente,
            Causa::Recursos => CausaFallo::Lleno,
            Causa::NoSoportado => CausaFallo::NoSoportado,
        };
        Fallo::nuevo(causa, format!("{}", e))
    }
}
