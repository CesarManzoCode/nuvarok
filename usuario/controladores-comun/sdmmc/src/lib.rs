//! Tarjetas SD (de SDSC a SDUC, UHS-I), eMMC (4.x y 5.x, hasta HS400 con
//! estrobo mejorado, con cola de órdenes) y SDIO, sobre un anfitrión cualquiera.
//!
//! Un módulo implementa `Anfitrion` para su controlador y entrega las ranuras a
//! `Tarjetas`, que es el controlador de la familia `almacenamiento`.

#![no_std]

extern crate alloc;

pub mod anfitrion;
mod cola;
mod control;
mod identificar;
mod mmc;
pub mod protocolo;
mod ranura;
mod registros;
mod sd;
mod sdio;
mod tarjeta;
mod unidades;

pub use anfitrion::{Ancho, Anfitrion, Capacidades, Carga, Clase, Comando, ErrorBus, Formato, Modo, Senal, Sucesos};
pub use anfitrion::{ocr, tipos, uhs};
pub use control::Tarjetas;
