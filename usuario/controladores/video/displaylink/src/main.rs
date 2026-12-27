//! Los adaptadores DisplayLink USB 2.0 (DL-1x0 y DL-1x5). Los DL-3xxx en
//! adelante van cifrados y sin documentación: se reconocen y se dice.
//! Declaración: `docs/declaraciones/ctl-video-displaylink.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod protocolo;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

/// DisplayLink.
const DISPLAYLINK: u16 = 0x17e9;

controlador::modulo! {
    nombre: "ctl-video-displaylink",
    familia: Video,
    reglas: &[Regla::usb_fabricante(DISPLAYLINK)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = aparato::Adaptador::nuevo(aparato.usb()?)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
