//! Lo que comparten los módulos de los Wi-Fi de Qualcomm Atheros
//! (ath6kl, ath10k, ath11k y ath12k).

#![no_std]

extern crate alloc;

pub mod archivos;
pub mod bmi;
pub mod htc;
pub mod le;
pub mod tlv;
pub mod mac;
