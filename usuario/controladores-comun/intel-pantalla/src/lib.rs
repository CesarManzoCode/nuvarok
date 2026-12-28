//! Lo que comparten los módulos de las gráficas de Intel (generaciones 4 a 12)
//! para la pantalla. Declaración: `docs/declaraciones/intel-pantalla.md`.
//!
//! - `opregion`: la zona que deja el firmware en memoria (ASLS): el VBT, el EDID
//!   del panel y los pedidos de brillo del ACPI.
//! - `vbt`: la tabla de video del BIOS: qué hay en cada puerto y cómo es el panel.
//! - `gmbus`: el I²C del monitor por el controlador GMBUS o por los pines GPIO.
//! - `aux`: el canal AUX de DisplayPort y eDP.
//! - `mipi`: los paneles MIPI DSI según el VBT y sus secuencias de órdenes.
//!
//! Nada de aquí conoce una generación: cada módulo dice las direcciones de sus
//! registros y el formato que usa su chip. Todo acceso es por el BAR 0.

#![no_std]

extern crate alloc;

pub mod aux;
pub mod gmbus;
pub mod mipi;
pub mod opregion;
pub mod vbt;
