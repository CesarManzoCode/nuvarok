//! Los errores del servicio `usuarios` y cómo viajan.
//!
//! Cada fallo lleva su código (para que el programa lo compare) y el texto
//! completo de qué falló y con qué (D-035). Los que traen un número (cuánto
//! esperar, el largo mínimo) lo llevan en el `detalle`.

use alloc::format;
use alloc::string::String;

/// Por qué falló una operación del servicio de usuarios.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorUsuarios {
    /// El nombre o la contraseña no son los de ninguna cuenta (no dice cuál
    /// de los dos falló).
    Credenciales,
    /// Demasiados intentos fallidos: hay que esperar `ms` milisegundos.
    Esperar(u64),
    /// La cuenta está bloqueada por quien administra.
    CuentaBloqueada,
    /// La cuenta venció.
    CuentaVencida,
    /// La contraseña venció: hay que cambiarla antes de entrar.
    ContrasenaVencida,
    /// La conexión no tiene una sesión.
    SinSesion,
    /// La conexión ya tiene una sesión.
    YaHaySesion,
    /// La sesión no tiene el derecho que la operación pide.
    SinDerecho,
    /// No existe el usuario, el grupo o el derecho.
    NoExiste,
    /// Ya existe uno con ese nombre.
    YaExiste,
    /// El nombre no es válido.
    NombreInvalido,
    /// El número ya lo tiene otro.
    NumeroEnUso,
    /// Ya no quedan números libres.
    NumerosAgotados,
    /// No se puede quitar porque algo depende de ello (un grupo es el
    /// principal de un usuario).
    EnUso,
    /// La operación no se puede hacer sobre el dueño de la máquina.
    EsDueno,
    /// La contraseña es más corta que el mínimo (`detalle` = el mínimo).
    ContrasenaCorta(u32),
    /// Un argumento no es válido (largo, caracteres, lo que se pidió).
    Invalido,
    /// No se pudo leer o guardar la base de usuarios.
    Almacen,
    /// No se pudo derivar la contraseña (memoria, azar).
    Derivacion,
    /// No se pudo crear la conexión con el servicio de archivos.
    Archivos,
    /// Falló la huella: no hay lector, está ocupado o la lectura no sirvió.
    Huella,
}

impl ErrorUsuarios {
    /// El código que viaja y el detalle numérico que lo acompaña.
    pub fn codigo(&self) -> (u32, u64) {
        match self {
            ErrorUsuarios::Credenciales => (1, 0),
            ErrorUsuarios::Esperar(ms) => (2, *ms),
            ErrorUsuarios::CuentaBloqueada => (3, 0),
            ErrorUsuarios::CuentaVencida => (4, 0),
            ErrorUsuarios::ContrasenaVencida => (5, 0),
            ErrorUsuarios::SinSesion => (6, 0),
            ErrorUsuarios::YaHaySesion => (7, 0),
            ErrorUsuarios::SinDerecho => (8, 0),
            ErrorUsuarios::NoExiste => (9, 0),
            ErrorUsuarios::YaExiste => (10, 0),
            ErrorUsuarios::NombreInvalido => (11, 0),
            ErrorUsuarios::NumeroEnUso => (12, 0),
            ErrorUsuarios::NumerosAgotados => (13, 0),
            ErrorUsuarios::EnUso => (14, 0),
            ErrorUsuarios::EsDueno => (15, 0),
            ErrorUsuarios::ContrasenaCorta(m) => (16, u64::from(*m)),
            ErrorUsuarios::Invalido => (17, 0),
            ErrorUsuarios::Almacen => (18, 0),
            ErrorUsuarios::Derivacion => (19, 0),
            ErrorUsuarios::Archivos => (20, 0),
            ErrorUsuarios::Huella => (21, 0),
        }
    }

    /// El error que corresponde a un código recibido.
    pub fn desde_codigo(codigo: u32, detalle: u64) -> Option<ErrorUsuarios> {
        Some(match codigo {
            1 => ErrorUsuarios::Credenciales,
            2 => ErrorUsuarios::Esperar(detalle),
            3 => ErrorUsuarios::CuentaBloqueada,
            4 => ErrorUsuarios::CuentaVencida,
            5 => ErrorUsuarios::ContrasenaVencida,
            6 => ErrorUsuarios::SinSesion,
            7 => ErrorUsuarios::YaHaySesion,
            8 => ErrorUsuarios::SinDerecho,
            9 => ErrorUsuarios::NoExiste,
            10 => ErrorUsuarios::YaExiste,
            11 => ErrorUsuarios::NombreInvalido,
            12 => ErrorUsuarios::NumeroEnUso,
            13 => ErrorUsuarios::NumerosAgotados,
            14 => ErrorUsuarios::EnUso,
            15 => ErrorUsuarios::EsDueno,
            16 => ErrorUsuarios::ContrasenaCorta(detalle as u32),
            17 => ErrorUsuarios::Invalido,
            18 => ErrorUsuarios::Almacen,
            19 => ErrorUsuarios::Derivacion,
            20 => ErrorUsuarios::Archivos,
            21 => ErrorUsuarios::Huella,
            _ => return None,
        })
    }

    /// Nombre corto, sin detalles.
    pub fn nombre(&self) -> &'static str {
        match self {
            ErrorUsuarios::Credenciales => "nombre o contraseña incorrectos",
            ErrorUsuarios::Esperar(_) => "demasiados intentos fallidos: hay que esperar",
            ErrorUsuarios::CuentaBloqueada => "cuenta bloqueada",
            ErrorUsuarios::CuentaVencida => "cuenta vencida",
            ErrorUsuarios::ContrasenaVencida => "contraseña vencida",
            ErrorUsuarios::SinSesion => "la conexión no tiene sesión",
            ErrorUsuarios::YaHaySesion => "la conexión ya tiene sesión",
            ErrorUsuarios::SinDerecho => "sin el derecho que se necesita",
            ErrorUsuarios::NoExiste => "no existe",
            ErrorUsuarios::YaExiste => "ya existe",
            ErrorUsuarios::NombreInvalido => "nombre inválido",
            ErrorUsuarios::NumeroEnUso => "el número ya está en uso",
            ErrorUsuarios::NumerosAgotados => "no quedan números libres",
            ErrorUsuarios::EnUso => "algo depende de esto",
            ErrorUsuarios::EsDueno => "no se puede hacer eso con el dueño de la máquina",
            ErrorUsuarios::ContrasenaCorta(_) => "contraseña demasiado corta",
            ErrorUsuarios::Invalido => "argumento inválido",
            ErrorUsuarios::Almacen => "falló la base de usuarios en el servicio de archivos",
            ErrorUsuarios::Derivacion => "falló la derivación de la contraseña",
            ErrorUsuarios::Archivos => "falló la conexión con el servicio de archivos",
            ErrorUsuarios::Huella => "falló la huella",
        }
    }
}

impl core::fmt::Display for ErrorUsuarios {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorUsuarios::Esperar(ms) => write!(f, "{} ({} ms)", self.nombre(), ms),
            ErrorUsuarios::ContrasenaCorta(m) => write!(f, "{} (mínimo {})", self.nombre(), m),
            _ => f.write_str(self.nombre()),
        }
    }
}

/// Un fallo con el texto completo de qué pasó.
#[derive(Clone, Debug)]
pub struct Fallo {
    pub error: ErrorUsuarios,
    pub texto: String,
}

impl Fallo {
    pub fn nuevo(error: ErrorUsuarios, texto: impl Into<String>) -> Fallo {
        Fallo { error, texto: texto.into() }
    }
}

impl core::fmt::Display for Fallo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.texto.is_empty() {
            write!(f, "{}", self.error)
        } else {
            f.write_str(&self.texto)
        }
    }
}

/// Resultado con un [`Fallo`].
pub type R<T> = Result<T, Fallo>;

/// Abreviatura para armar un fallo con texto formateado.
pub fn fallo(error: ErrorUsuarios, texto: String) -> Fallo {
    Fallo { error, texto }
}

/// Texto de «no existe el usuario `nombre`».
pub fn sin_usuario(nombre: &str) -> Fallo {
    fallo(ErrorUsuarios::NoExiste, format!("no existe el usuario «{}»", nombre))
}

/// Texto de «no existe el grupo `nombre`».
pub fn sin_grupo(nombre: &str) -> Fallo {
    fallo(ErrorUsuarios::NoExiste, format!("no existe el grupo «{}»", nombre))
}
