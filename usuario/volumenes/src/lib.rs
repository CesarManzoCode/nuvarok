//! Volúmenes lógicos (LVM) sobre uno o varios aparatos de bloques.
//! Declaración: `docs/declaraciones/volumenes.md`.
//!
//! El formato en disco es el de LVM2: etiqueta `LABELONE`, cabecera de volumen
//! físico, área de metadatos circular con el texto del grupo, las excepciones
//! persistentes de las instantáneas, el diario de regiones de los espejos y
//! los metadatos de la reserva delgada. El código es propio (D-011).

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use comun::bloques::ErrorBloques;

mod delgado;
mod excepciones;
mod formato;
mod grupo;
mod modelo;
mod nucleo;
mod operaciones;
pub mod texto;

pub use formato::{crc_lvm, reconocer};
pub use grupo::{Grupo, GrupoDe, Volumen, VolumenDe};

/// Por qué falló una operación de volúmenes. Cada caso lleva lo que se estaba
/// haciendo y los valores (D-035).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorVolumenes {
    /// Un aparato falló al leer, escribir o vaciar.
    Aparato { que: String, error: ErrorBloques },
    /// El contenido de un disco no es lo que el formato exige.
    Formato(String),
    /// Faltan volúmenes físicos (sus identificadores).
    Falta(Vec<String>),
    /// No hay un volumen (lógico o físico) con ese nombre.
    NoExiste(String),
    /// Ya hay algo con ese nombre, o el aparato ya pertenece a un grupo.
    YaExiste(String),
    /// Lo que se quiere cambiar está abierto o del que depende otra cosa.
    EnUso(String),
    /// No alcanzan las extensiones, los bloques o el área.
    SinEspacio(String),
    /// Reconocido y rechazado, con la explicación.
    NoSoportado(String),
    /// El pedido no tiene sentido.
    Argumento(String),
    /// El grupo o el volumen no admite escritura.
    SoloLectura,
    /// La instantánea se llenó y quedó inválida.
    Invalida(String),
}

impl fmt::Display for ErrorVolumenes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ErrorVolumenes::*;
        match self {
            Aparato { que, error } => write!(f, "{}: {:?}", que, error),
            Formato(t) => write!(f, "formato: {}", t),
            Falta(v) => write!(f, "faltan volúmenes físicos: {}", v.join(", ")),
            NoExiste(t) => write!(f, "no existe: {}", t),
            YaExiste(t) => write!(f, "ya existe: {}", t),
            EnUso(t) => write!(f, "en uso: {}", t),
            SinEspacio(t) => write!(f, "sin espacio: {}", t),
            NoSoportado(t) => write!(f, "no soportado: {}", t),
            Argumento(t) => write!(f, "pedido no válido: {}", t),
            SoloLectura => f.write_str("solo lectura"),
            Invalida(t) => write!(f, "instantánea inválida: {}", t),
        }
    }
}

/// Lo que dice la etiqueta de un aparato que es un volumen físico.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoFisico {
    /// Identificador con guiones, como lo muestra `pvs -o uuid`.
    pub uuid: String,
    pub bytes: u64,
    /// Byte donde empiezan los datos (`pe_start`).
    pub inicio_datos: u64,
    /// Nombre del grupo al que pertenece; `None` si no pertenece a ninguno o
    /// no tiene área de metadatos.
    pub grupo: Option<String>,
    pub id_grupo: Option<String>,
    /// Número de secuencia de los metadatos que guarda.
    pub secuencia: u64,
}

/// Cómo se crea un grupo.
#[derive(Clone, Debug)]
pub struct Opciones {
    /// Bytes de cada extensión: potencia de dos, al menos 128 KiB.
    pub extension: u64,
}

impl Default for Opciones {
    fn default() -> Opciones {
        Opciones { extension: 4 << 20 }
    }
}

/// Cómo se abre un grupo.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpcionesAbrir {
    /// Abrir aunque falten volúmenes físicos; los volúmenes que los usan no
    /// abren.
    pub parcial: bool,
    /// No escribir nada: ni reparar copias atrasadas ni terminar lo que quedó
    /// a medias.
    pub solo_lectura: bool,
}

/// Clase de volumen lógico que se crea.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tipo {
    Lineal,
    /// En franjas sobre `franjas` volúmenes físicos distintos, de `trozo`
    /// bytes (0: 64 KiB).
    Franjas { franjas: u32, trozo: u32 },
    /// `copias` copias (2 o más), cada una en un físico distinto, con diario
    /// en disco: tras un corte solo se resincroniza lo que quedó a medias.
    Espejo { copias: u32 },
    /// Como `Espejo`, sin diario: se resincroniza entero al abrirlo.
    EspejoSinDiario { copias: u32 },
    /// Depósito de reserva delgada; el tamaño pedido es el de sus datos.
    Deposito { bytes_bloque: u64 },
    /// Volumen delgado en el depósito del grupo; si no hay ninguno se crea
    /// `deposito` con la mitad de lo libre (o el tamaño pedido, si es más y
    /// cabe). El tamaño pedido es el virtual.
    Delgado,
    /// Volumen delgado dentro del depósito dado.
    DelgadoEn { deposito: String },
}

/// Un volumen físico del grupo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoFisicoGrupo {
    /// Nombre dentro del grupo (`pv0`…).
    pub nombre: String,
    pub uuid: String,
    /// `AparatoBloques::identidad` del aparato presente.
    pub identidad: Option<u64>,
    pub presente: bool,
    pub extensiones: u64,
    pub libres: u64,
}

/// El grupo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoGrupo {
    pub nombre: String,
    pub uuid: String,
    pub secuencia: u64,
    pub bytes_extension: u64,
    pub extensiones: u64,
    pub libres: u64,
    pub fisicos: Vec<InfoFisicoGrupo>,
    pub solo_lectura: bool,
}

/// Un volumen lógico visible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoVolumen {
    pub nombre: String,
    pub uuid: String,
    pub bytes: u64,
    /// `lineal`, `franjas`, `espejo`, `instantánea`, `depósito`, `delgado` o
    /// el nombre del tipo de LVM2 que no se soporta.
    pub tipo: String,
    /// Origen, si es una instantánea.
    pub origen: Option<String>,
    /// Si es una instantánea: porcentaje usado, o `None` si quedó inválida.
    pub lleno: Option<u8>,
    /// Por qué no se puede abrir, si no se puede.
    pub impedimento: Option<String>,
}

/// Cuánto avanzó un paso de `mover_extensiones`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progreso {
    /// Extensiones ya movidas desde que empezó a vaciarse el físico.
    pub hecho: u64,
    /// `hecho` más las que quedan.
    pub total: u64,
    pub terminado: bool,
}

/// Código de `ErrorBloques::Aparato` que dan los volúmenes: el texto completo
/// queda en `Volumen::ultimo_error`.
pub const ERROR_VOLUMEN: u64 = 0x4C56_4D00;
