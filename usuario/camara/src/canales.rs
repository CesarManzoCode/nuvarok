//! Con qué se sintoniza un canal si solo se dice el sistema y la frecuencia.

use alloc::vec::Vec;

use controlador::familias::camara::{Fec, Lnb, Modulacion, Parametros, Sistema};

/// Los anchos y velocidades habituales de cada sistema; en satélite, 18 V
/// (polarización horizontal) y sin tono.
pub fn parametros(sistema: Sistema, frecuencia_hz: u64) -> Parametros {
    let satelite = matches!(sistema, Sistema::DvbS | Sistema::DvbS2);
    Parametros {
        sistema,
        frecuencia_hz,
        ancho_hz: match sistema {
            Sistema::DvbS | Sistema::DvbS2 => 0,
            Sistema::Atsc | Sistema::IsdbT | Sistema::ClearQam => 6_000_000,
            _ => 8_000_000,
        },
        simbolos: match sistema {
            Sistema::DvbS | Sistema::DvbS2 => 27_500_000,
            Sistema::DvbC | Sistema::ClearQam => 6_900_000,
            _ => 0,
        },
        modulacion: Modulacion::Auto,
        fec: Fec::Auto,
        flujo: None,
        lnb: satelite.then(|| Lnb { voltios: 18, tono: false, diseqc: Vec::new() }),
    }
}
