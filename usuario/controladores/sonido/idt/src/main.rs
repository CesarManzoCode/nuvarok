//! Los códecs IDT y Sigmatel (STAC92xx, 92HDxx): el genérico con el
//! amplificador externo por su línea GPIO o por EAPD y los arreglos del equipo
//! (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod modelos;

use alloc::boxed::Box;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{Arreglo, Gpio, Modelo, PerfilEapd, armar};

/// El amplificador de los altavoces cuelga de la línea GPIO 0.
const GPIO0: &[Arreglo] = &[Arreglo { gpio: Some(Gpio { mascara: 0x01, direccion: 0x01, dato: 0x01 }), ..Arreglo::NINGUNO }];

controlador::modulo! {
    nombre: "ctl-sonido-idt",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x111d), Regla::hda_fabricante(0x8384)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    let id = hda.identificador();
    let (tabla, base): (&'static [Modelo], &'static [Arreglo]) = match id {
        0x8384_7690 => (modelos::STAC9200_FIXUP_TBL, &[]),
        0x8384_7632..=0x8384_7637 => (modelos::STAC925X_FIXUP_TBL, &[]),
        0x8384_7680..=0x8384_7683 | 0x8384_7880 | 0x8384_7882 => (modelos::STAC922X_FIXUP_TBL, &[]),
        0x8384_7614..=0x8384_7629 | 0x8384_7638 | 0x8384_7645 | 0x8384_7646 => (modelos::STAC927X_FIXUP_TBL, GPIO0),
        0x8384_7698 | 0x8384_76a0..=0x8384_76a7 => (modelos::STAC9205_FIXUP_TBL, GPIO0),
        0x8384_7661 | 0x8384_7662 | 0x8384_7664 => (modelos::STAC9872_FIXUP_TBL, &[]),
        0x111d_7674..=0x111d_7676 | 0x111d_76c0..=0x111d_76cf => (modelos::STAC92HD73XX_FIXUP_TBL, GPIO0),
        0x111d_7603 | 0x111d_7608 | 0x111d_76b0..=0x111d_76b7 => (modelos::STAC92HD71BXX_FIXUP_TBL, GPIO0),
        0x111d_7695 => (modelos::STAC92HD95_FIXUP_TBL, &[]),
        _ => (modelos::STAC92HD83XXX_FIXUP_TBL, &[]),
    };
    Ok(Componente::Codec(Box::new(armar(hda, avisos, tabla, base, |_| PerfilEapd)?)))
}
