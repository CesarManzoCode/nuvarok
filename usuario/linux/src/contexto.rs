//! Lo que esta instancia recibió de la sesión y usan todas las partes.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::{Mutex, Una};
use biblioteca::{Canal, Grupo};
use entorno::Sesion;

use crate::mundo::Mundo;

/// Quién abrió la sesión.
#[derive(Clone, Debug, Default)]
pub struct Persona {
    pub nombre: String,
    pub uid: u32,
    pub gid: u32,
    pub grupos: Vec<u32>,
    /// Carpeta de inicio en Nuvarok (`/personas/<nombre>`).
    pub inicio: String,
}

pub struct Contexto {
    pub sesion: Mutex<Sesion>,
    pub persona: Persona,
    /// Conexión con `archivos` de la persona.
    pub archivos: Arc<archivos::Cliente>,
    /// Conexiones de máquina que da `sistema`; `None` = esa pieza no corre.
    pub red: Option<Canal>,
    pub sonido: Option<Canal>,
    /// Grupo del núcleo donde nacen los procesos de Linux.
    pub grupo: Grupo,
    pub mundos: Mutex<Vec<Arc<Mundo>>>,
}

pub static CONTEXTO: Una<Contexto> = Una::new();

/// El contexto. `main` lo inicia antes de crear el primer hilo.
pub fn contexto() -> &'static Contexto {
    match CONTEXTO.obtener() {
        Some(c) => c,
        None => panic!("linux: se pidió el contexto antes de iniciarlo"),
    }
}
