//! Servicio de sincronización de la hora por red: un cliente NTPv4 (RFC 5905)
//! de modo usuario sobre los sockets UDP del servicio `red`.
//! Declaración: `docs/declaraciones/hora.md`.
//!
//! - `ntp`: el paquete NTP, sus marcas de tiempo y qué respuestas se rechazan.
//! - `filtro`: filtro de muestras por servidor, selección por intersección,
//!   agrupamiento y combinación.
//! - `disciplina`: cuándo se salta, cuánto se corrige la velocidad del reloj y
//!   la estimación de la deriva; los segundos intercalares.
//! - `protocolo` y `cliente`: el canal de nombre `hora`.
//! - `servicio`: el bucle del servicio.
//!
//! `ntp`, `filtro` y `disciplina` son funciones puras: no leen ningún reloj ni
//! hablan con nadie.

#![no_std]

extern crate alloc;

pub mod cliente;
pub mod disciplina;
pub mod filtro;
pub mod ntp;
pub mod protocolo;
mod servicio;

pub use cliente::Cliente;
pub use servicio::{Entradas, servir};

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "hora";
/// Nombre del canal con el servicio `red` (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_RED: &str = "red";
/// Nombre del recurso de reloj (`papel::RECURSO`) en el mensaje inicial. Sin
/// él el servicio mide, pero no puede corregir el reloj.
pub const NOMBRE_RELOJ: &str = "reloj";
/// El programa del servicio en el paquete de arranque.
pub const NOMBRE_ARCHIVO: &str = "hora.elf";
/// El nombre del proceso del servicio.
pub const NOMBRE_PROCESO: &str = "hora";
