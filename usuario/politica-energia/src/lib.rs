//! Política de energía de modo usuario: el protocolo del servicio
//! `politica-energia` y el cliente que lo habla.
//!
//! El núcleo solo ofrece los mecanismos (reposo de las CPU, frecuencia,
//! suspender, apagar, reiniciar, eventos de botones y tapa); qué perfil usar y
//! cuándo dormir lo decide este servicio, y todo lo que decide lo elige el
//! usuario. Lo que el usuario no eligió se comporta como una máquina Linux
//! normal (`Config::POR_OMISION`, D-009), sin nada de la interfaz de Linux
//! (D-031). Declaración: `docs/declaraciones/politica-energia.md`.
//!
//! - `protocolo`: órdenes, claves, perfiles, acciones, inhibiciones, avisos y
//!   la forma en bytes de cada mensaje.
//! - `cliente`: `Cliente` sobre un canal con el servicio, `Inhibicion` y
//!   `Suscripcion`.

#![no_std]

extern crate alloc;

pub mod cliente;
pub mod protocolo;

pub use cliente::{Cliente, Inhibicion, Suscripcion};
pub use protocolo::{Aviso, Config, Estado, Vivo};
