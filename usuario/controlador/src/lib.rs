//! La interfaz de los controladores de Nuvarok.
//!
//! Un **módulo** es un controlador (o una familia de chips) en un `.so` propio.
//! Lo elige el servicio `catalogo` por los identificadores del aparato, y el
//! servicio de su familia (`red`, `sonido`…) lo mapea en su proceso, lo arranca
//! con el aparato y lo usa por el trait de esa familia.
//!
//! # Para escribir un módulo
//! - `modulo!` (en `modulo`): su nombre, su familia, sus reglas y su inicio.
//! - `Contexto`: lo que recibe al arrancar: el aparato, los avisos, el firmware.
//! - `familias`: el trait que implementa, uno por familia.
//! - `pci`: registros, memoria DMA, anillos, interrupciones y capacidades.
//! - `buses`: los aparatos que no son PCI (USB, I²C, SPI, GPIO, SDIO…).
//! - `espera`: esperar al hardware con un plazo.
//! - `Fallo`: el único tipo de error, siempre con el texto completo.
//!
//! El ejemplo completo está en `docs/declaraciones/controlador.md` («Cómo se
//! escribe un módulo») y uno real en `usuario/controladores/red/rtl8168`.
//!
//! # Para el servicio que los usa
//! - `gestor`: del aparato en la lista del administrador al controlador en
//!   marcha, con sus reintentos: es lo que usa un servicio.
//! - `remoto`: los buses de otro servicio, por un canal.
//! - `del_equipo`: lo del firmware del equipo, leído por quien lanza el servicio.
//! - `cargador`: comprueba, mapea y arranca un módulo, y lo quita.
//! - `catalogo`: el cliente del servicio que los elige y los entrega.
//! - `Identidad`: con qué se le pregunta al catálogo.

#![no_std]

extern crate alloc;

pub mod avisos;
pub mod buses;
pub mod cargador;
pub mod catalogo;
pub mod del_equipo;
pub mod espera;
pub mod fallo;
pub mod familias;
pub mod firmware;
pub mod gestor;
pub mod modulo;
pub mod pci;
pub mod remoto;
pub mod smbios;

pub use avisos::Avisos;
pub use fallo::{Causa, Con, Fallo};
pub use firmware::{Firmware, FuenteFirmware};
pub use modulo::{AparatoModulo, Contexto};
pub use paquete_controladores::regla::{self as reglas, Bus, Identidad, Regla};
pub use paquete_controladores::indice::{self, Candidato};
pub use paquete_controladores::{Huella, ficha, texto_huella};

/// La huella de esta construcción (`build.rs`): un módulo y el servicio que lo
/// carga tienen que tener la misma.
pub const HUELLA: Huella = include!(concat!(env!("OUT_DIR"), "/huella.rs"));
