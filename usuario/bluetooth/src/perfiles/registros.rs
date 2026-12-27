//! Lectura de los registros SDP de otro aparato y números que varios perfiles
//! comparten.

use bluetooth_pila::datos::Uuid;
use bluetooth_pila::sdp::{ATRIBUTO_CLASES, ATRIBUTO_PERFILES, ATRIBUTO_PROTOCOLOS, Elemento, Registro};

fn hijos(e: &Elemento) -> &[Elemento] {
    match e {
        Elemento::Secuencia(v) | Elemento::Alternativa(v) => v,
        _ => &[],
    }
}

/// El registro que declara esa clase de servicio.
pub fn de_clase(registros: &[Registro], clase: u16) -> Option<&Registro> {
    registros.iter().find(|r| tiene_clase(r, clase))
}

pub fn tiene_clase(r: &Registro, clase: u16) -> bool {
    let u = Uuid::de16(clase);
    r.0.get(&ATRIBUTO_CLASES).is_some_and(|e| hijos(e).iter().any(|x| *x == Elemento::Uuid(u)))
}

pub fn entero(r: &Registro, atributo: u16) -> Option<u64> {
    match r.0.get(&atributo) {
        Some(Elemento::Entero(v, _)) => u64::try_from(*v).ok(),
        Some(Elemento::Booleano(b)) => Some(u64::from(*b)),
        _ => None,
    }
}

pub fn texto(r: &Registro, atributo: u16) -> Option<&[u8]> {
    match r.0.get(&atributo) {
        Some(Elemento::Texto(t)) => Some(t),
        _ => None,
    }
}

pub fn secuencia(r: &Registro, atributo: u16) -> &[Elemento] {
    r.0.get(&atributo).map_or(&[], hijos)
}

pub fn elementos(e: &Elemento) -> &[Elemento] {
    hijos(e)
}

/// La versión del perfil que anuncia el registro.
pub fn version_perfil(r: &Registro, perfil: u16) -> Option<u16> {
    let u = Uuid::de16(perfil);
    secuencia(r, ATRIBUTO_PERFILES).iter().find_map(|p| match hijos(p) {
        [Elemento::Uuid(x), Elemento::Entero(v, _), ..] if *x == u => u16::try_from(*v).ok(),
        _ => None,
    })
}

/// El PSM de L2CAP de la lista de protocolos (o de la adicional).
pub fn psm(r: &Registro) -> Option<u16> {
    r.protocolo(Uuid::de16(0x0100))
}

/// El canal de RFCOMM.
pub fn canal_rfcomm(r: &Registro) -> Option<u8> {
    r.protocolo(Uuid::de16(0x0003)).and_then(|c| u8::try_from(c).ok())
}

/// El PSM de una capa adicional (atributo 0x000D: la navegación de AVRCP).
pub fn psm_adicional(r: &Registro) -> Option<u16> {
    let u = Elemento::Uuid(Uuid::de16(0x0100));
    secuencia(r, 0x000d).iter().flat_map(hijos).find_map(|capa| match hijos(capa) {
        [x, Elemento::Entero(v, _), ..] if *x == u => u16::try_from(*v).ok(),
        _ => None,
    })
}

/// Los protocolos principales, para quien necesite mirar la lista entera.
pub fn protocolos(r: &Registro) -> &[Elemento] {
    secuencia(r, ATRIBUTO_PROTOCOLOS)
}
