//! Lo de *Sound Open Firmware* que no depende del fabricante del DSP (I-111):
//! las imágenes de firmware, la topología y los dos protocolos de mensajes. La
//! plataforma (Intel, AMD) pone el arranque del DSP, los buzones, el DMA y la
//! configuración de sus enlaces.

#![no_std]

extern crate alloc;

pub mod bytes;
pub mod firmware;
pub mod tokens;
pub mod tplg;
pub mod buzon;
pub mod ipc3;
pub mod ipc4;
pub mod motor;
