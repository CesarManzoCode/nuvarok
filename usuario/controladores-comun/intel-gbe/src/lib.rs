//! Lo común del Ethernet Intel de 1 y 2,5 Gbit/s.
//!
//! Los cuatro módulos (`e1000`, `e1000e`, `igb`, `igc`) son la misma máquina con
//! variantes: registros en BAR0, anillos de descriptores de 16 bytes, filtros
//! MTA/RAR/VFTA, contadores que se borran al leer y un PHY por MDIC. Aquí está
//! todo eso y el `Motor`, que cumple `ControladorRed` sobre una `Variante`; cada
//! módulo solo escribe lo que su chip hace distinto.
//!
//! Los datos de hardware salen de los manuales públicos de Intel (8254x
//! Software Developer's Manual; hojas del 82574, 82576, I210, I350 e I225/I226)
//! y del comportamiento conocido de los chips; el código es propio (D-011).

#![no_std]

extern crate alloc;

pub mod anillos;
pub mod motor;
pub mod nvm;
pub mod phy;
pub mod regs;
pub mod semaforo;
pub mod tramas;

pub use motor::{Msix, Motor, Rasgos, Variante, estado_de_status, reiniciar_mac};
pub use anillos::Trocear;
pub use regs::Regs;

/// El fabricante PCI de Intel.
pub const INTEL: u16 = 0x8086;
