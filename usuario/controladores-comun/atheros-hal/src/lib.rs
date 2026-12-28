//! Lo común de los controladores de wifi Atheros (AR5210 a QCA9565 y AR9271).
//!
//! - `acceso`: los registros, por PCI o por USB.
//! - `tablas`: las tablas iniciales por revisión.
//! - `canal`, `tasas`: el canal del chip y sus códigos de velocidad.
//! - `trama`: lo que hay que saber de una trama 802.11 para pasársela al chip.
//! - `claves`: la caché de claves (la misma en ath5k y ath9k).
//! - `regulacion`: dominio y límites por canal (CTL) de la EEPROM.
//! - `radar`: el detector de radares a partir de los pulsos que ve el chip.
//! - `ath9`: el manejo de AR5416 en adelante, para `ath9k` y `ath9k-htc`.

#![no_std]

extern crate alloc;

pub mod acceso;
pub mod ath9;
pub mod baliza;
pub mod canal;
pub mod claves;
pub mod radar;
pub mod regulacion;
pub mod tablas;
pub mod tasas;
pub mod trama;
