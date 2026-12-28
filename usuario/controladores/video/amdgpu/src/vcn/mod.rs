//! Video comprimido por el aparato: JPEG de VCN 1 a 5 (`jpeg`; el de VCN 1, `jpeg1`), la
//! decodificación de H.264, H.265, VP9 y AV1 de UVD 7 y VCN 1 a 5 (`video`,
//! con sus registros por generación, su motor y sus mensajes) y la
//! codificación de H.264, H.265 y AV1: en VCN, por `codificador` y
//! `codificacion`; en Vega, H.264 por el VCE (`vce`, `vce_ordenes`) y H.265 por
//! UVD.

pub mod anillo;
pub mod av1;
pub mod avc;
pub mod carga;
pub mod codificacion;
pub mod codificador;
pub mod flujo_jpeg;
pub mod generacion;
pub mod hevc;
pub mod jpeg;
mod jpeg1;
pub mod mensaje;
pub mod motor;
pub mod norma;
pub mod registros;
pub mod tallas;
pub mod vce;
pub mod vce_ordenes;
pub mod video;
pub mod vp9;
