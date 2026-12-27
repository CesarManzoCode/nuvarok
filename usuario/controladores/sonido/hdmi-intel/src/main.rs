//! Los códecs HDMI/DisplayPort de las gráficas de Intel: el genérico, después
//! de encender por sus verbos todos los pines y conversores y el modo
//! DisplayPort 1.2 (varios monitores, MST) (I-110).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::buses::hda::CodecHda;
use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

use codec_hda::{Bus, Perfil, armar};

controlador::modulo! {
    nombre: "ctl-sonido-hdmi-intel",
    familia: Sonido,
    reglas: &[Regla::hda_fabricante(0x8086)],
    firmware: &[],
    iniciar: iniciar,
}

const V_LEER_PROPIO: u16 = 0xf81;
const V_FIJAR_PROPIO: u16 = 0x781;
const TODOS_LOS_PINES: u32 = 0x01;
const DISPLAYPORT_1_2: u32 = 0x02;

/// El nodo de fabricante, desde Haswell; los anteriores no tienen.
fn nodo_propio(codec: u32) -> Option<u8> {
    match codec & 0xffff {
        0x2807..=0x280b => Some(0x08),
        0x2800 | 0x280c | 0x280d => Some(0x0b),
        0x280f | 0x2812..=0x2823 => Some(0x02),
        _ => None,
    }
}

/// Enciende lo que la gráfica deja apagado. Se pierde al quitar la energía.
fn habilitar(hda: &dyn CodecHda, nodo: u8) -> Result<(), Fallo> {
    for bit in [TODOS_LOS_PINES, DISPLAYPORT_1_2] {
        let ahora = hda.verbo(nodo, V_LEER_PROPIO, 0)?;
        if ahora != u32::MAX && ahora & bit == 0 {
            hda.verbo(nodo, V_FIJAR_PROPIO, (ahora | bit) as u8)?;
        }
    }
    Ok(())
}

struct Intel {
    nodo: Option<u8>,
}

impl Perfil for Intel {
    fn antes_de_reanudar(&mut self, bus: &Bus) -> Result<(), Fallo> {
        match self.nodo {
            Some(nodo) => habilitar(&*bus.hda, nodo),
            None => Ok(()),
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, .. } = contexto;
    let hda = aparato.hda()?;
    let nodo = nodo_propio(hda.identificador());
    // Antes de recorrer el códec: cambia los nodos que muestra. Si falla queda
    // con los que venían encendidos.
    let fallo = nodo.and_then(|n| habilitar(&*hda, n).err());
    if let Some(f) = fallo {
        return Err(f.en("encender los pines y conversores de la gráfica de Intel"));
    }
    Ok(Componente::Codec(Box::new(armar(hda, avisos, &[], &[], move |_| Intel { nodo })?)))
}
