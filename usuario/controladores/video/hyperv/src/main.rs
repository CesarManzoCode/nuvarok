//! El video sintético de Hyper-V, por su canal de VMBus, en las dos
//! generaciones de máquina. La memoria de video se pone en un tramo de
//! direcciones que da el canal. Declaración:
//! `docs/declaraciones/ctl-video-hyperv.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod synthvid;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

/// El tipo `{da0a7802-e377-4aac-8e77-0558eb1073f8}` en el orden de memoria.
const SYNTHVID: [u8; 16] = [0x02, 0x78, 0x0a, 0xda, 0x77, 0xe3, 0xac, 0x4a, 0x8e, 0x77, 0x05, 0x58, 0xeb, 0x10, 0x73, 0xf8];

controlador::modulo! {
    nombre: "ctl-video-hyperv",
    familia: Video,
    reglas: &[Regla::vmbus(SYNTHVID)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = aparato::Sintetico::nuevo(aparato.vmbus()?, &avisos)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
