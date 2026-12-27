//! NFC por encima del lector: los mensajes NDEF, leer y escribir las etiquetas
//! de los cinco tipos del NFC Forum, presentarse como una etiqueta, y los
//! protocolos que un controlador (o un programa con un PN532 en un puerto
//! serie) necesita.
//!
//! Declaración: `docs/declaraciones/nfc.md`.

#![no_std]

extern crate alloc;

pub mod emulacion;
pub mod etiqueta;
pub mod hsu;
pub mod isodep;
pub mod ndef;
pub mod pn53x;
