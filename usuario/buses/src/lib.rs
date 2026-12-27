//! Servicio de los buses del equipo que no son PCI ni USB: I²C, SMBus, SPI, GPIO,
//! puertos serie, SDIO, virtio y VMBus. Carga sus controladores, resuelve qué
//! cuelga de cada uno según el ACPI y lo publica en el administrador, donde lo
//! toma el servicio de su familia como a cualquier otro aparato.
//!
//! También aloja familias chicas que no piden un proceso propio (`familias`):
//! USB-C, la plataforma, Thunderbolt con USB4, los módems y los periféricos.
//!
//! # Hilos
//! - El principal (`servicio`) es el único que llama a los controladores.
//! - `hijos` lee el ACPI, publica y abre: puede esperar al AML.
//! - Uno por cliente de un aparato (`controlador::remoto::servir_aparte`), uno por
//!   controlador de pines (`pines`) y uno por espacio del AML (`espacios`).
//!
//! # Mensaje inicial
//! `papel::CANAL`: el del servicio (`NOMBRE_CANAL`), el administrador y el
//! catálogo. `papel::RECURSO`: el de energía y los de `RECURSOS`.
//!
//! Declaración: `docs/declaraciones/buses.md`.

#![no_std]

extern crate alloc;

mod apple;
mod concesion;
mod enlace_usbc;
mod equipo;
mod espacios;
pub mod familias;
mod hijos;
mod lineas;
pub mod modem;
pub mod periferico;
mod paneles;
mod pines;
pub mod plataforma;
pub mod protocolo;
mod servicio;
mod sondeo;
pub mod thunderbolt;
pub mod usbc;

pub use protocolo::{Cliente, NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR};
pub use servicio::{Vecino, servir};

use biblioteca::interfaz::TipoRecurso;

/// Nombre del recurso de puertos de E/S en el mensaje inicial.
pub const RECURSO_PUERTOS: &str = "puertos";
/// El de memoria física. No se llama como el de `video`: en un `anfitrion` los
/// recursos se reparten por su nombre.
pub const RECURSO_MEMORIA: &str = "memoria-chipset";

/// El de dentro de una máquina virtual (`biblioteca::anfitrion`): lo usan los
/// controladores de sus buses.
pub const RECURSO_ANFITRION: &str = "anfitrion";

/// Lo que hace falta para los controladores del chipset cuyos registros no están
/// en un BAR (`concesion`) y para los de una máquina virtual.
pub const RECURSOS: [(TipoRecurso, &str); 4] = [
    (TipoRecurso::PuertosEs, RECURSO_PUERTOS),
    (TipoRecurso::MemoriaFisica, RECURSO_MEMORIA),
    (TipoRecurso::Acpi, thunderbolt::RECURSO_ACPI),
    (TipoRecurso::Anfitrion, RECURSO_ANFITRION),
];
