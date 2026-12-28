//! Los buses que no son PCI, vistos por un controlador.
//!
//! Cada uno es un trait: lo implementa quien maneja el bus (el servicio `usb`,
//! un controlador de I²C…) y lo usa el módulo del aparato, sin saber quién está
//! detrás. Todas las llamadas que esperan llevan su plazo.
//!
//! Lo que el aparato hace por su cuenta (una transferencia que termina, una
//! línea que cambia, un aviso del firmware) llega como un aviso del `Avisos` que
//! el módulo pasa al pedirlo, con el número que él elija.

pub mod acpi;
pub mod anfitrion;
pub mod concesion;
pub mod gpio;
pub mod hda;
pub mod i2c;
pub mod i3c;
pub mod sdio;
pub mod serie;
pub mod spi;
pub mod usb;
pub mod virtio;
pub mod vmbus;
pub mod xen;
