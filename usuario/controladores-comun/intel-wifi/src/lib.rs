//! Lo común del wifi Intel.
//!
//! Los módulos `intel-dvm` (series 5000, 6000, 1000 y 2000) e `intel` (7000 en
//! adelante) hablan con firmware muy distintos, pero todos se alcanzan igual:
//! un BAR con el estado del chip, una ventana a sus periféricos, un anillo de
//! recepción y colas de envío. Aquí está eso y la lectura del archivo del
//! firmware; qué se le dice al firmware es de cada módulo.
//!
//! Los datos de hardware se cotejaron contra los controladores de Linux
//! (iwlwifi) y OpenBSD (iwm, iwx, iwn); el código es propio (D-011, I-093).

#![no_std]

extern crate alloc;

pub mod chip;
pub mod datos;
pub mod reg;
pub mod tasas;
pub mod transporte;
pub mod ucode;
pub mod volcado;

mod acceso;
mod arranque;
mod colas;
mod energia;
mod interrupcion;
mod ordenes;
mod recibir;

pub use chip::{Familia, Mac};
pub use colas::{EnTramite, Ficha, Pedida, Rasguno, Reparto, Salida};
pub use datos::{Arma, en8, en16, en32, en64, rebanada};
pub use interrupcion::Causas;
pub use recibir::Paq;
pub use transporte::Transporte;
pub use ucode::{Clase, Seccion, Ucode};
pub use volcado::Tablas;

/// El fabricante PCI de Intel.
pub const INTEL: u16 = 0x8086;
