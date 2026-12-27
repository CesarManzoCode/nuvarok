//! Los códecs VIA (VT17xx, VT18xx, VT20xx): el genérico con EAPD y los
//! arreglos del equipo (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod modelos;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{PerfilEapd, armar};

controlador::modulo! {
    nombre: "ctl-sonido-via",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x1106)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    Ok(Componente::Codec(Box::new(armar(hda, avisos, modelos::VT2002P_FIXUPS, &[], |_| PerfilEapd)?)))
}
