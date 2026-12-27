//! Las VGA emuladas de PC: la estándar de QEMU y la de Bochs (interfaz DISPI) y
//! la Cirrus Logic GD5446. Declaración: `docs/declaraciones/ctl-video-bochs.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod cirrus;
mod estandar;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Causa, Contexto, Fallo, Regla};

/// VGA estándar de QEMU y adaptador de Bochs.
const BOCHS: (u16, u16) = (0x1234, 0x1111);
const CIRRUS_5446: (u16, u16) = (0x1013, 0x00b8);

controlador::modulo! {
    nombre: "ctl-video-bochs",
    familia: Video,
    reglas: &[Regla::pci(BOCHS.0, BOCHS.1), Regla::pci(CIRRUS_5446.0, CIRRUS_5446.1)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, recursos, .. } = contexto;
    let aparato = aparato.pci()?;
    let (fabricante, modelo, _) = video_marco::identidad_pci(&aparato)?;
    video_marco::habilitar_memoria(&aparato)?;
    match (fabricante, modelo) {
        BOCHS => video_marco::Marco::nuevo(estandar::Estandar::nueva(aparato, &recursos)?, diario, &avisos),
        CIRRUS_5446 => video_marco::Marco::nuevo(cirrus::Cirrus::nueva(aparato, &recursos)?, diario, &avisos),
        _ => Err(Fallo::nuevo(Causa::NoSoportado, alloc::format!("{:04x}:{:04x} no es una VGA de Bochs ni Cirrus", fabricante, modelo))),
    }
}
