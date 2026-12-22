//! Manejador de video de modo usuario para la gráfica Radeon integrada.
//! Declaración: `docs/declaraciones/video.md`.
//!
//! # Mensaje inicial
//! - `papel::CANAL` «video»: el canal de servicio (`protocolo`).
//! - `papel::CANAL` «aparatos»: una conexión con el administrador de aparatos.
//! - `papel::RECURSO` «pantalla» (`PantallaObtener`, `PantallaCambiar`) y
//!   «memoria-fisica» (la sombra del BIOS de video).
//! - `papel::PROGRAMA` `gpu-*.bin`: el microcódigo de la gráfica.
//! - El recurso de energía (`biblioteca::energia`).

#![no_std]

extern crate alloc;

pub mod base;
pub mod cliente;
pub mod dibujo;
pub mod edid;
pub mod infoframe;
pub mod atom;
pub mod aceleracion;
pub mod gpu;
pub mod audio;
pub mod interfaz;
pub mod pantalla;
pub mod protocolo;
mod servicio;
pub mod tiempos;

use alloc::string::String;
use alloc::vec::Vec;

use administrador::EntradaAparato;
use biblioteca as nv;
use nv::interfaz::{TipoRecurso, papel};
use nv::{Inicio, Memoria, Recurso};

pub use servicio::servir;

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "video";
/// Nombre del canal con el administrador de aparatos en el mensaje inicial.
pub const NOMBRE_CANAL_APARATOS: &str = "aparatos";
/// Nombres de los recursos en el mensaje inicial.
pub const RECURSO_PANTALLA: &str = "pantalla";
pub const RECURSO_MEMORIA_FISICA: &str = "memoria-fisica";
/// Los recursos que pide el manejador además del de energía.
pub const RECURSOS: [(TipoRecurso, &str); 2] =
    [(TipoRecurso::Pantalla, RECURSO_PANTALLA), (TipoRecurso::MemoriaFisica, RECURSO_MEMORIA_FISICA)];
/// Nombre del microcódigo en el paquete de arranque: `gpu-<nombre>.bin`.
const PREFIJO_MICROCODIGO: &str = "gpu-";
const SUFIJO_MICROCODIGO: &str = ".bin";

/// Qué aparatos maneja: la gráfica de AMD.
pub fn usa(e: &EntradaAparato) -> bool {
    e.clase == 0x03 && e.fabricante == base::aparato::AMD && !e.desconocido()
}

/// Qué archivos del paquete de arranque necesita.
pub fn usa_archivo(nombre: &str) -> bool {
    nombre.starts_with(PREFIJO_MICROCODIGO) && nombre.ends_with(SUFIJO_MICROCODIGO)
}

/// Lo que recibe el servicio además de sus canales.
#[derive(Default)]
pub struct Entregas {
    /// Recursos por nombre (`RECURSOS`).
    pub recursos: Vec<(String, Recurso)>,
    /// Archivos del paquete de arranque (`usa_archivo`).
    pub archivos: Vec<(String, Memoria)>,
}

impl Entregas {
    /// Las toma del mensaje inicial de un programa propio.
    pub fn tomar(inicio: &mut Inicio) -> Entregas {
        let mut entregas = Entregas::default();
        for (_, nombre) in RECURSOS {
            if let Some(m) = inicio.tomar_papel(papel::RECURSO, Some(nombre)) {
                entregas.recursos.push((m.nombre, Recurso::desde_manija(m.manija)));
            }
        }
        entregas.archivos = inicio
            .tomar_programas()
            .into_iter()
            .filter(|p| usa_archivo(&p.nombre))
            .map(|p| (p.nombre, p.memoria))
            .collect();
        entregas
    }
}
