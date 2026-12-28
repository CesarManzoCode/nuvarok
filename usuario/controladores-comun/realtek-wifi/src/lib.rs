//! Lo que comparten los módulos de wifi Realtek (`realtek-ac` y `realtek-ax`):
//! el camino al chip (registros por PCIe, USB o SDIO), separado del chip mismo,
//! las secuencias de encendido, las tablas del fabricante, la lectura de las
//! cabeceras 802.11 y el núcleo de la calibración I/Q, que también usa
//! `realtek-wifi-n`.

#![no_std]

extern crate alloc;

pub mod datos;
pub mod iqk;
pub mod pcie;
pub mod regs;
pub mod sdio;
pub mod secuencia;
pub mod trama;
pub mod usb;

pub use datos::{Condicion, Contenedor};
pub use regs::{Camino, Regs, Via};

/// Las colas de envío que distingue el chip, además de las cuatro de acceso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cola {
    Fondo,
    Normal,
    Video,
    Voz,
    /// Tramas de gestión.
    Gestion,
    /// De grupo que salen tras la baliza.
    Alta,
    /// La baliza y las páginas reservadas (también la carga del firmware).
    Baliza,
    /// Órdenes largas al firmware (H2C por paquete).
    Orden,
}

impl Cola {
    pub const TODAS: [Cola; 8] =
        [Cola::Fondo, Cola::Normal, Cola::Video, Cola::Voz, Cola::Gestion, Cola::Alta, Cola::Baliza, Cola::Orden];

    pub fn indice(self) -> usize {
        self as usize
    }
}
