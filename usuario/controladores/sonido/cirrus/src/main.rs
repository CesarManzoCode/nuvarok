//! Los códecs HD Audio de Cirrus Logic: CS4206/7/8, CS4210/3 y el puente
//! CS8409 con su códec acompañante CS42L42 (I-110).

#![no_std]
#![no_main]

extern crate alloc;

mod cs42xx;
mod cs8409;
mod datos8409;
mod modelos;

use alloc::boxed::Box;

use controlador::buses::hda::CodecHda;
use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{Bus, CodecFabricante, PerfilEapd, armar};

controlador::modulo! {
    nombre: "ctl-sonido-cirrus",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x1013)],
    firmware: &[],
    iniciar: iniciar,
}

/// Coeficientes del nodo de fabricante de un Cirrus.
pub fn fijar_coeficiente(bus: &Bus, nodo: u16, indice: u16, valor: u16) -> Result<(), Fallo> {
    bus.v4(nodo, codec_hda::verbos::V4_FIJAR_INDICE_COEFICIENTE, u32::from(indice))?;
    bus.v4(nodo, codec_hda::verbos::V4_FIJAR_COEFICIENTE, u32::from(valor))?;
    Ok(())
}

pub fn leer_coeficiente(bus: &Bus, nodo: u16, indice: u16) -> Result<u16, Fallo> {
    bus.v4(nodo, codec_hda::verbos::V4_FIJAR_INDICE_COEFICIENTE, u32::from(indice))?;
    Ok(bus.v4(nodo, codec_hda::verbos::V4_LEER_COEFICIENTE, 0)? as u16)
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda: Box<dyn CodecHda> = aparato.hda()?;
    let id = hda.identificador();
    match id {
        0x1013_8409 => cs8409::iniciar(hda, avisos),
        0x1013_4206 | 0x1013_4207 | 0x1013_4208 | 0x1013_4210 | 0x1013_4213 => cs42xx::iniciar(hda, avisos),
        _ => {
            let codec: CodecFabricante<PerfilEapd> = armar(hda, avisos, &[], &[], |_| PerfilEapd)?;
            Ok(Componente::Codec(Box::new(codec)))
        }
    }
}
