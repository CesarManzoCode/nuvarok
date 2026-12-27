//! Las gráficas de VirtualBox VBoxVGA y VBoxSVGA. (VMSVGA, la otra, es la de
//! VMware.) Declaración: `docs/declaraciones/ctl-video-vbox.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod hgsmi;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-video-vbox",
    familia: Video,
    reglas: &[Regla::pci(0x80ee, 0xbeef)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, recursos, .. } = contexto;
    let chip = aparato::Vbox::nueva(aparato.pci()?, &recursos)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
