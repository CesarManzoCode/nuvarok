//! Los chips 802.11be. Comparten la forma del controlador con los 802.11ax,
//! pero el MAC, el enlace, los descriptores y las órdenes son otros.

pub mod d;
pub mod descarga;
pub mod efuse;
pub mod encendido;
pub mod enlace;
pub mod mac;
mod multienlace;
pub mod phy;
pub mod red;
pub mod rfk;
