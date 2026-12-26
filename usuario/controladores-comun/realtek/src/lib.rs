//! Lo común a los Ethernet Realtek de la familia 8169: RTL8169/8110,
//! RTL8168/8111, RTL810x y los de 2,5 a 10 Gbit/s (8125, 8126, 8127). Lo usan
//! los módulos `ctl-red-rtl8168` y `ctl-red-rtl8125`; cada uno pone la tabla de
//! sus versiones (`Version`) y lo que cada una pide al arrancar y en su PHY.
//!
//! Escrito con las hojas públicas y los datos de registros y secuencias que se
//! aprenden de otros sistemas; el código y su estructura son propios (D-011).
//! Investigación: I-078.

#![no_std]

extern crate alloc;

mod anillos;
mod driver;
mod enlace;
mod energia;
pub mod firmware;
pub mod hw;
pub mod phy;
pub mod tramas;
pub mod version;

pub use driver::{Realtek, iniciar};
pub use firmware::Programa;
pub use hw::Hw;
pub use phy::Phy;
pub use version::{Entrada, Version};
