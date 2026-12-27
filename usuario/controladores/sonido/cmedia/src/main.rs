//! Los códecs HD Audio de C-Media (CMI9880 y CMI8888) y su controlador de
//! códec en las tarjetas Oxygen HD: su grafo se lee entero, solo piden EAPD.

#![no_std]
#![no_main]

extern crate alloc;


use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{PerfilEapd, armar};

controlador::modulo! {
    nombre: "ctl-sonido-cmedia",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x13f6), Regla::hda_fabricante(0x434d)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    Ok(Componente::Codec(Box::new(armar(hda, avisos, &[], &[], |_| PerfilEapd)?)))
}
