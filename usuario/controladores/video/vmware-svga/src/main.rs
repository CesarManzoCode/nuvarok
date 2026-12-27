//! VMware SVGA II (también la de VirtualBox VMSVGA) y SVGA3, sin 3D.
//! Declaración: `docs/declaraciones/ctl-video-vmware-svga.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

/// VMware.
const VMWARE: u16 = 0x15ad;
const SVGA2: u16 = 0x0405;
const SVGA3: u16 = 0x0406;

controlador::modulo! {
    nombre: "ctl-video-vmware-svga",
    familia: Video,
    reglas: &[Regla::pci(VMWARE, SVGA2), Regla::pci(VMWARE, SVGA3)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = aparato::Svga::nuevo(aparato.pci()?)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
