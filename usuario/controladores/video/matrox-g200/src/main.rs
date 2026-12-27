//! Matrox G200 de los controladores de gestión de servidores.
//! Declaración: `docs/declaraciones/ctl-video-matrox-g200.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod pll;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Causa, Contexto, Fallo, Regla};

/// Matrox.
const MATROX: u16 = 0x102b;

controlador::modulo! {
    nombre: "ctl-video-matrox-g200",
    familia: Video,
    reglas: &[
        Regla::pci(MATROX, 0x0520),
        Regla::pci(MATROX, 0x0521),
        Regla::pci(MATROX, 0x0522),
        Regla::pci(MATROX, 0x0524),
        Regla::pci(MATROX, 0x0530),
        Regla::pci(MATROX, 0x0532),
        Regla::pci(MATROX, 0x0533),
        Regla::pci(MATROX, 0x0534),
        Regla::pci(MATROX, 0x0536),
        Regla::pci(MATROX, 0x0538),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let (_, modelo, _) = video_marco::identidad_pci(&aparato)?;
    let Some(variante) = pll::Variante::de(modelo) else {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("Matrox {:04x}: la G200 de escritorio necesita los relojes de su BIOS y no está escrita; queda la imagen del firmware", modelo),
        ));
    };
    let chip = aparato::G200::nuevo(aparato, variante)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
