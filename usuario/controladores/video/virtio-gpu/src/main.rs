//! La gráfica virtio (virtio-gpu) en 2D. Declaración:
//! `docs/declaraciones/ctl-video-virtio-gpu.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod cola;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

/// El tipo de aparato virtio de una gráfica.
const VIRTIO_GPU: u32 = 16;

controlador::modulo! {
    nombre: "ctl-video-virtio-gpu",
    familia: Video,
    reglas: &[Regla::virtio(VIRTIO_GPU)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = aparato::Gpu::nueva(aparato.virtio()?, &avisos)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
