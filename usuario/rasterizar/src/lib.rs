//! El dibujo por programa de documentos para las impresoras que no los entienden:
//! PDF, PostScript, JPEG y PNG sobre un lienzo de píxeles.

#![no_std]

extern crate alloc;

pub mod camino;
pub mod color;
pub mod documento;
pub mod fax;
pub mod filtros;
pub mod fuentes;
pub mod hoja;
pub mod imagen;
pub mod jpeg;
pub mod lienzo;
pub mod numeros;
pub mod pdf;
pub mod png;
pub mod ps;
