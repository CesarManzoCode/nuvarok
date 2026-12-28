//! Lo común del Wi-Fi MediaTek.
//!
//! Los chips MediaTek (los de la familia «mt76») comparten la forma de llegar a
//! sus registros (PCIe con ventanas, o pedidos de fabricante por USB), los
//! anillos de descriptores WFDMA, y desde la generación «connac» también el
//! idioma del MCU, el formato del firmware y los descriptores de envío y de
//! recepción. Aquí está eso; cada módulo escribe lo que su chip hace distinto.
//!
//! Los datos de hardware (registros, identificadores, formatos) están cotejados
//! contra las fuentes que anota `docs/investigacion/externa/I-098.md`; el código
//! es propio (D-011).

#![no_std]

extern crate alloc;

pub mod aire;
pub mod anillos;
pub mod bytes;
pub mod connac;
pub mod connac3;
pub mod junta;
pub mod mcu;
pub mod pcie;
pub mod radar;
pub mod recorrido;
pub mod registros;
pub mod reloj;
pub mod sdio;
pub mod tablas;
pub mod tasas;
pub mod trama;
pub mod usb;

/// El fabricante PCI de MediaTek.
pub const MEDIATEK: u16 = 0x14c3;
/// Su identificador de fabricante USB.
pub const MEDIATEK_USB: u16 = 0x0e8d;
