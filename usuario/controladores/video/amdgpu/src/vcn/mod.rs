//! Video comprimido por el aparato (VCN): JPEG de VCN 2 a 4 (`jpeg`) y la
//! decodificación de H.264, H.265, VP9 y AV1 de VCN 1 a 5 (`video`), con sus
//! registros por generación, su motor y sus mensajes.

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
pub mod mensaje;
pub mod motor;
pub mod norma;
pub mod registros;
pub mod tallas;
pub mod vce;
pub mod vce_ordenes;
pub mod video;
pub mod vp9;
