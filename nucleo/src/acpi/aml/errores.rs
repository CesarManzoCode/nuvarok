//! Errores del intérprete AML: qué pasó, el detalle y dónde.

use alloc::string::String;
use core::fmt;

use comun::llamadas::Error;

/// Clase de un error del intérprete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaseErrorAml {
    /// El intérprete todavía no se inició.
    NoIniciado,
    /// El código AML no tiene la forma que exige la gramática.
    Formato,
    /// Un nombre no existe en el espacio de nombres.
    NoEncontrado,
    /// Se quiso crear un objeto que ya existe.
    YaExiste,
    /// Un operando no es del tipo que pide la operación.
    TipoInvalido,
    /// Un índice o un acceso cae fuera del objeto o de la región.
    FueraDeRango,
    /// División o módulo por cero.
    DivisionPorCero,
    /// Se alcanzó un límite del intérprete (pila, profundidad, vueltas, tamaño).
    Limite,
    /// Acceso a un espacio de regiones sin manejador instalado.
    SinManejador,
    /// El acceso al hardware falló.
    Hardware,
    /// El firmware ejecutó `Fatal`.
    Fatal,
    /// Venció un plazo (candado global del firmware).
    TiempoAgotado,
    /// Un argumento de quien llama no es válido.
    ArgumentoInvalido,
    /// No hubo memoria.
    SinMemoria,
    /// Se rompió una invariante del propio intérprete.
    Interno,
}

impl ClaseErrorAml {
    pub const fn nombre(self) -> &'static str {
        match self {
            ClaseErrorAml::NoIniciado => "no iniciado",
            ClaseErrorAml::Formato => "formato",
            ClaseErrorAml::NoEncontrado => "no encontrado",
            ClaseErrorAml::YaExiste => "ya existe",
            ClaseErrorAml::TipoInvalido => "tipo inválido",
            ClaseErrorAml::FueraDeRango => "fuera de rango",
            ClaseErrorAml::DivisionPorCero => "división por cero",
            ClaseErrorAml::Limite => "límite",
            ClaseErrorAml::SinManejador => "sin manejador",
            ClaseErrorAml::Hardware => "hardware",
            ClaseErrorAml::Fatal => "fatal del firmware",
            ClaseErrorAml::TiempoAgotado => "tiempo agotado",
            ClaseErrorAml::ArgumentoInvalido => "argumento inválido",
            ClaseErrorAml::SinMemoria => "sin memoria",
            ClaseErrorAml::Interno => "interno",
        }
    }
}

/// Dónde ocurrió un error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ubicacion {
    /// Tabla del código (`DSDT`, `SSDT#2`, `Load#1`).
    pub tabla: String,
    /// Desplazamiento en bytes desde el inicio de la tabla (con su cabecera).
    pub desplazamiento: usize,
    /// Ruta del método que se ejecutaba, o `(carga de la tabla)`.
    pub metodo: String,
}

/// Error del intérprete AML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorAml {
    pub clase: ClaseErrorAml,
    pub detalle: String,
    /// El lugar más interno donde ocurrió (`None` si fue fuera de todo código,
    /// por ejemplo al buscar la ruta pedida).
    pub ubicacion: Option<Ubicacion>,
}

impl ErrorAml {
    pub fn nuevo(clase: ClaseErrorAml, detalle: String) -> ErrorAml {
        ErrorAml {
            clase,
            detalle,
            ubicacion: None,
        }
    }

    /// El error equivalente de la interfaz de llamadas.
    pub const fn como_error(&self) -> Error {
        match self.clase {
            ClaseErrorAml::NoIniciado => Error::EstadoIncorrecto,
            ClaseErrorAml::Formato => Error::FormatoInvalido,
            ClaseErrorAml::NoEncontrado => Error::NoEncontrado,
            ClaseErrorAml::YaExiste => Error::YaExiste,
            ClaseErrorAml::TipoInvalido => Error::TipoIncorrecto,
            ClaseErrorAml::FueraDeRango => Error::FueraDeRango,
            ClaseErrorAml::DivisionPorCero => Error::ArgumentoInvalido,
            ClaseErrorAml::Limite => Error::SinRecursos,
            ClaseErrorAml::SinManejador => Error::NoSoportado,
            ClaseErrorAml::Hardware => Error::Hardware,
            ClaseErrorAml::Fatal => Error::Hardware,
            ClaseErrorAml::TiempoAgotado => Error::PlazoVencido,
            ClaseErrorAml::ArgumentoInvalido => Error::ArgumentoInvalido,
            ClaseErrorAml::SinMemoria => Error::SinMemoria,
            ClaseErrorAml::Interno => Error::Interno,
        }
    }
}

impl fmt::Display for ErrorAml {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.clase.nombre(), self.detalle)?;
        if let Some(u) = &self.ubicacion {
            write!(f, " (en {}, {}+{:#x})", u.metodo, u.tabla, u.desplazamiento)?;
        }
        Ok(())
    }
}

impl From<ErrorAml> for Error {
    fn from(e: ErrorAml) -> Error {
        e.como_error()
    }
}
