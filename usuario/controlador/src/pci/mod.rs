//! Ayudas para los controladores de aparatos PCI y PCIe.
//!
//! - `Registros` (`mmio`): los registros de un BAR, con los límites comprobados.
//! - `Coherente`, `Tramos` y `Dma` (`dma`): memoria que el aparato lee y escribe.
//! - `Anillo` (`anillo`): los índices de una cola circular de descriptores.
//! - `Vectores` (`irq`): MSI-X, MSI o INTx, lo que haya.
//! - `Capacidades` (`capacidades`): el espacio de configuración.
//!
//! El orden de siempre al arrancar: mapear los registros, detener el chip,
//! pedir los vectores, reservar la memoria DMA y **solo entonces** encender el
//! bus maestro (`Aparato::bus_maestro(true)`). Al soltar el controlador, al
//! revés: detener el DMA del chip, apagar el bus maestro y después soltar la
//! memoria. Un `Drop` del controlador que haga los dos primeros pasos basta: los
//! campos se sueltan después.

pub mod anillo;
pub mod capacidades;
pub mod dma;
pub mod irq;
pub mod mmio;

pub use anillo::Anillo;
pub use capacidades::Capacidades;
pub use dma::{Coherente, Dma, Fijada, Tramo, Tramos, publicar, recoger};
pub use irq::Vectores;
pub use mmio::Registros;
