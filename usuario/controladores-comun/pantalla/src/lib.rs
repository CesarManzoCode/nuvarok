//! Lo que sirve a toda gráfica para hablar con un monitor.
//! Declaración: `docs/declaraciones/pantalla.md`.
//!
//! - `edid`, `tiempos`, `infoframe`: qué es el monitor, con qué tiempos y qué
//!   paquetes acompañan a la imagen.
//! - `ddc`: I²C con el monitor (EDID, SCDC), y `canal_aux`: el canal AUX de
//!   DisplayPort, que también lleva I²C.
//! - `enlace`: capacidades, entrenamiento y estado de un enlace DisplayPort.
//! - `mst`: varios monitores por un DisplayPort.
//! - `dsc`: la compresión del cable.
//! - `panel`: el brillo de un eDP que se maneja por AUX.
//!
//! El módulo de cada gráfica pone solo lo que toca sus registros: los traits
//! `ddc::Ddc`, `canal_aux::Aux` y `enlace::Transmisor`.

#![no_std]

extern crate alloc;

pub mod canal_aux;
pub mod ddc;
pub mod dsc;
pub mod edid;
pub mod enlace;
pub mod infoframe;
pub mod interfaz;
pub mod mst;
pub mod panel;
pub mod tiempos;

pub use interfaz::{Falla, R};
