//! Hasta cuánto juntar el servicio en un A-MSDU: lo que cabe en un envío del
//! chip. El aviso reemplaza a los acuerdos como regla para juntar, así que lleva
//! también en qué TID se acordó.

use controlador::familias::wifi::{AccionBa, Evento};

/// El de una estación recién puesta: aún no se acordó nada.
pub fn inicial(estacion: u16, largo: u16) -> Evento {
    Evento::JuntaHasta { estacion, tids: 0, largo }
}

/// Pone al día `tids` con un cambio de la agregación; el aviso, si cambió.
pub fn aviso(estacion: u16, tids: &mut u8, tid: u8, que: &AccionBa, largo: u16) -> Option<Evento> {
    let bit = 1u8 << (tid & 7);
    let nuevo = match *que {
        AccionBa::Enviar { amsdu: true, .. } => *tids | bit,
        AccionBa::Enviar { amsdu: false, .. } | AccionBa::DejarDeEnviar => *tids & !bit,
        AccionBa::PrepararEnvio | AccionBa::RecibirDesde { .. } | AccionBa::DejarDeRecibir => return None,
    };
    if nuevo == *tids {
        return None;
    }
    *tids = nuevo;
    Some(Evento::JuntaHasta { estacion, tids: nuevo, largo })
}
