//! Lo que comparten todas las pruebas: las manijas iniciales que usan.

use alloc::string::String;

use biblioteca as nv;
use nv::{Error, Grupo, Recurso};

use crate::informe::{Con, Falla};

pub struct Ctx {
    grupo: Option<Grupo>,
    raiz: Option<Recurso>,
    /// CPU del sistema.
    pub cpus: u32,
}

impl Ctx {
    pub fn nuevo(grupo: Option<Grupo>, raiz: Option<Recurso>) -> Ctx {
        let cpus = match &raiz {
            Some(r) => r.mediciones_sistema().map(|m| m.cpus).unwrap_or(1).max(1),
            None => 1,
        };
        Ctx { grupo, raiz, cpus }
    }

    /// Otra copia, para un hilo aparte.
    pub fn duplicar(&self) -> Result<Ctx, Falla> {
        Ok(Ctx {
            grupo: Some(Grupo::desde_manija(self.grupo()?.duplicar_igual().en("ManijaDuplicar del grupo")?)),
            raiz: Some(Recurso::desde_manija(self.raiz()?.duplicar_igual().en("ManijaDuplicar del recurso raíz")?)),
            cpus: self.cpus,
        })
    }

    pub fn grupo(&self) -> Result<&Grupo, Falla> {
        self.grupo.as_ref().ok_or_else(|| {
            Falla::con_error(
                String::from("el mensaje inicial no trajo el grupo raíz"),
                Error::NoEncontrado,
            )
        })
    }

    pub fn raiz(&self) -> Result<&Recurso, Falla> {
        self.raiz.as_ref().ok_or_else(|| {
            Falla::con_error(
                String::from("el mensaje inicial no trajo el recurso raíz"),
                Error::NoEncontrado,
            )
        })
    }
}
