//! Errores del cargador: qué paso falló y por qué, siempre completo (D-035).

use crate::uefi::{nombre_estado, Estado};
use comun::elf::ErrorElf;
use core::fmt;

/// Causa de un fallo.
#[derive(Clone, Copy)]
pub enum Causa {
    /// Un servicio de UEFI devolvió este estado.
    Uefi(Estado),
    /// Un servicio de UEFI devolvió este estado y esto era lo que se intentaba.
    UefiEn(&'static str, Estado),
    /// El ELF no se puede usar.
    Elf(ErrorElf),
    /// Algo del propio cargador, dicho con palabras.
    Mensaje(&'static str),
    /// Algo del propio cargador con un número que lo explica.
    MensajeNumero(&'static str, u64),
}

/// Un paso del arranque que falló.
#[derive(Clone, Copy)]
pub struct Fallo {
    pub paso: &'static str,
    pub causa: Causa,
}

impl Fallo {
    pub fn nuevo(paso: &'static str, causa: Causa) -> Fallo {
        Fallo { paso, causa }
    }

    pub fn uefi(paso: &'static str, estado: Estado) -> Fallo {
        Fallo { paso, causa: Causa::Uefi(estado) }
    }

    pub fn mensaje(paso: &'static str, texto: &'static str) -> Fallo {
        Fallo { paso, causa: Causa::Mensaje(texto) }
    }
}

impl fmt::Display for Causa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Causa::Uefi(estado) => write!(f, "estado UEFI {:#018x} ({})", estado, nombre_estado(estado)),
            Causa::UefiEn(que, estado) => {
                write!(f, "{}: estado UEFI {:#018x} ({})", que, estado, nombre_estado(estado))
            }
            Causa::Elf(error) => write!(f, "ELF inválido: {}", error),
            Causa::Mensaje(texto) => f.write_str(texto),
            Causa::MensajeNumero(texto, numero) => write!(f, "{} ({:#x})", texto, numero),
        }
    }
}
