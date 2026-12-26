//! Lo común a los WiFi Realtek 802.11n (8188C/8192C, 8188E, 8188F, 8192E,
//! 8723A y 8723B) por PCI, USB y SDIO: registros, encendido, firmware, eFuse,
//! MAC, banda base y radio, potencia, calibraciones, claves, tasas y el
//! controlador de la familia `wifi`. Cada módulo pone su transporte (`Bus`).
//!
//! Escrito con datos de registros y secuencias aprendidos de otros sistemas; el
//! código y su estructura son propios (D-011). Las tablas de los chips las saca
//! `herramientas/extraer_tablas.py`. Investigación: I-095.

#![no_std]

extern crate alloc;

pub mod bus;
pub mod chip;

mod calibracion;
mod claves;
mod efuse;
mod encendido;
mod firmware;
mod h2c;
mod mac;
mod nucleo;
mod potencia;
mod regs;
mod rf;
mod rx;
mod tablas;
mod tx;

pub use bus::{Bus, Cola, Recibido, Salidas, TipoBus};
pub use chip::Chip;
pub use nucleo::{Opciones, Realtek};
