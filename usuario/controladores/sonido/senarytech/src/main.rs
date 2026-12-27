//! Los códecs Senarytech (SN6186 y parientes, herencia de Conexant): el
//! genérico con EAPD encendido.

#![no_std]
#![no_main]

extern crate alloc;


use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{PerfilEapd, armar};

controlador::modulo! {
    nombre: "ctl-sonido-senarytech",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x1fa8)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    Ok(Componente::Codec(Box::new(armar(hda, avisos, &[], &[], |_| PerfilEapd)?)))
}
