//! La gráfica de los controladores de gestión ASPEED (AST2000 a AST2600).
//! Declaración: `docs/declaraciones/ctl-video-aspeed.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod tablas;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

/// ASPEED Technology.
const ASPEED: u16 = 0x1a03;

controlador::modulo! {
    nombre: "ctl-video-aspeed",
    familia: Video,
    reglas: &[Regla::pci(ASPEED, 0x2000), Regla::pci(ASPEED, 0x2010)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = aparato::Ast::nuevo(aparato.pci()?)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
