//! Lo que comparten los módulos de los Wi-Fi de Qualcomm Atheros
//! (ath6kl, ath10k, ath11k y ath12k).

#![no_std]

extern crate alloc;

pub mod archivos;
pub mod bmi;
pub mod ce_srng;
pub mod htc;
pub mod htt;
pub mod le;
pub mod tlv;
pub mod wlfw;
pub mod wmi;
pub mod zona;
pub mod mac;
pub mod mhi;
pub mod monitor;
pub mod pcie;
pub mod qmi;
pub mod qrtr;
pub mod radio_srng;
pub mod srng;
