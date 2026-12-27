//! MIDI por USB (MIDI Device Class 1.0 y 2.0) y el recorrido de los
//! descriptores crudos, que comparten los módulos `ctl-sonido-usb-midi` y
//! `ctl-sonido-usb-audio` (un aparato con una asociación de interfaces puede
//! entregar su MIDI junto con su audio).

#![no_std]

extern crate alloc;

pub mod descriptores;
pub mod flujo;
pub mod puertos;

pub use puertos::Midi;
