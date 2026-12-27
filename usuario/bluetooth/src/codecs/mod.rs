//! Los códecs de audio de los perfiles, propios: SBC en enteros, LC3 en coma
//! flotante.

pub mod bits;
pub mod lc3;
mod lc3_bits;
mod lc3_espectro;
mod lc3_sns;
mod lc3_tablas;
mod lc3_tns;
mod mat;
mod mdct;
pub mod sbc;
mod sbc_tablas;
