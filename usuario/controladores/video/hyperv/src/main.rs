//! El video sintético de Hyper-V (canal VMBus) y el adaptador PCI de las
//! máquinas de primera generación. Hoy no llega a mostrar nada: hace falta la
//! dirección física de la memoria de video y la base no la entrega; se dice y
//! queda la imagen del firmware. Declaración:
//! `docs/declaraciones/ctl-video-hyperv.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod synthvid;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{AparatoModulo, Causa, Contexto, Fallo, Regla};

/// El tipo `{da0a7802-e377-4aac-8e77-0558eb1073f8}` en el orden de memoria.
const SYNTHVID: [u8; 16] = [0x02, 0x78, 0x0a, 0xda, 0x77, 0xe3, 0xac, 0x4a, 0x8e, 0x77, 0x05, 0x58, 0xeb, 0x10, 0x73, 0xf8];
/// El adaptador PCI de la primera generación.
const PCI_FABRICANTE: u16 = 0x1414;
const PCI_APARATO: u16 = 0x5353;

controlador::modulo! {
    nombre: "ctl-video-hyperv",
    familia: Video,
    reglas: &[Regla::vmbus(SYNTHVID), Regla::pci(PCI_FABRICANTE, PCI_APARATO)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, recursos, .. } = contexto;
    match aparato {
        AparatoModulo::Vmbus(canal) => {
            // Antes de abrir el canal: sin memoria de video no se toca nada.
            let memoria = aparato::memoria_de_video(&recursos)?;
            let chip = aparato::Sintetico::nuevo(canal, memoria, &avisos)?;
            video_marco::Marco::nuevo(chip, diario, &avisos)
        }
        AparatoModulo::Pci(_) => Err(Fallo::nuevo(
            Causa::NoSoportado,
            "Hyper-V de primera generación: la memoria de video es el BAR 0 de este aparato, pero las órdenes van por el canal VMBus, que llega como otro aparato; queda la imagen del firmware",
        )),
        otro => Err(Fallo::nuevo(Causa::Argumento, alloc::format!("aparato de {} en el video de Hyper-V", otro.bus()))),
    }
}
