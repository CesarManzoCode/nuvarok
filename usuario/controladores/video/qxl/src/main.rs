//! La gráfica virtual QXL (SPICE) en su modo propio. Declaración:
//! `docs/declaraciones/ctl-video-qxl.md`.
//!
//! La pantalla es una superficie primaria en el BAR 0; el anfitrión solo se
//! entera de lo que se le manda dibujar, así que cada repaso copia la imagen
//! del cliente a la primaria con una orden `QXL_DRAW_COPY`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;

use alloc::boxed::Box;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-video-qxl",
    familia: Video,
    reglas: &[Regla::pci(0x1b36, 0x0100)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = aparato::Qxl::nuevo(aparato.pci()?)?;
    video_marco::Marco::nuevo(chip, diario, &avisos)
}
