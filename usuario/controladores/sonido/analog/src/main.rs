//! Los códecs de Analog Devices (AD188x, AD198x, AD199x): el genérico con
//! EAPD y los arreglos del equipo (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod modelos;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{Modelo, PerfilEapd, armar};

controlador::modulo! {
    nombre: "ctl-sonido-analog",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x11d4)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    let tabla: &'static [Modelo] = match hda.identificador() {
        0x11d4_1986 => modelos::AD1986A_FIXUP_TBL,
        0x11d4_1981 => modelos::AD1981_FIXUP_TBL,
        _ => modelos::AD1884_FIXUP_TBL,
    };
    Ok(Componente::Codec(Box::new(armar(hda, avisos, tabla, &[], |_| PerfilEapd)?)))
}
