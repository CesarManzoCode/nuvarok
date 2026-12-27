//! Módems celulares sin el hardware: los protocolos con que se les habla y las
//! tramas con que viajan sus datos. El transporte lo pone quien usa esto
//! (`Canal`); el servicio es la familia `modem` de `buses`.
//!
//! - `mbim`: MBIM 1.0 con las extensiones de Microsoft (MBIMEx 2.0 y 3.0).
//! - `qmi`: QMI (CTL, DMS, NAS, WDS, WDA, UIM, WMS), directo o dentro de MBIM.
//! - `at`: órdenes AT (3GPP TS 27.007 y 27.005).
//! - `xmmrpc`: el control de datos y radio de los Intel XMM7360.
//! - `esim`: la parte local del LPA de eSIM (GSMA SGP.22).
//! - `sms`: las PDU de 3GPP TS 23.040 y 23.038.
//! - `ncm`, `qmap`, `ppp`: cómo viajan los paquetes IP.
//! - `ethernet`: presenta un enlace de IP desnuda como una Ethernet.
//! - `fcc`: el desbloqueo de radio que algunos equipos exigen.
//!
//! Investigación: `docs/investigacion/externa/I-106.md`.

#![no_std]

extern crate alloc;

pub mod at;
pub mod bytes;
pub mod descarga;
pub mod esim;
pub mod ethernet;
pub mod fcc;
pub mod mbim;
pub mod mando;
pub mod marco;
pub mod md5;
pub mod ncm;
pub mod ppp;
pub mod protocolo;
pub mod qmap;
pub mod qmi;
pub mod sms;
pub mod tipos;
pub mod xmmrpc;

pub use protocolo::{Canal, Protocolo};
pub use tipos::*;
