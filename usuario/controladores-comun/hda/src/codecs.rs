//! Qué códecs hay en el enlace y a cuál acompañan los amplificadores sueltos.

use biblioteca as nv;
use codec_hda::verbos::{
    GRUPO_AUDIO, INTENTOS, NODO_RAIZ, P_NODOS, P_REVISION, P_TIPO_GRUPO, P_VENDEDOR, V_LEER_SUBSISTEMA,
};
use controlador::{Bus, Identidad};
use nv::tiempo::Duracion;

use crate::controlador_hda::Controlador;

/// Las direcciones de códec que caben en el enlace.
pub const DIRECCIONES: u8 = 15;

/// `_HID` de los amplificadores sueltos que acompañan a un códec de HD Audio.
const AMPLIFICADORES: [&str; 6] = ["CSC3551", "CLSA0100", "CLSA0101", "CSC3554", "CSC3556", "CSC3557"];

/// Vendedor, revisión y subsistema del códec en `direccion`; 0 lo que no diga
/// (quien lo recorra da la causa).
pub fn identificar(ctl: &mut Controlador, direccion: u8) -> (u32, u32, u32) {
    let mut vendedor = 0;
    for _ in 0..INTENTOS * 2 {
        match ctl.parametro(direccion, NODO_RAIZ, P_VENDEDOR) {
            Ok(v) if v != 0 && v != 0xffff_ffff => {
                vendedor = v;
                break;
            }
            _ => nv::hilo::dormir(Duracion::desde_ms(10)),
        }
    }
    if vendedor == 0 {
        return (0, 0, 0);
    }
    let revision = ctl.parametro(direccion, NODO_RAIZ, P_REVISION).unwrap_or(0);
    let nodos = ctl.parametro(direccion, NODO_RAIZ, P_NODOS).unwrap_or(0);
    let (primero, cantidad) = (((nodos >> 16) & 0xff) as u16, (nodos & 0xff) as u16);
    let mut subsistema = 0;
    for grupo in primero..primero.saturating_add(cantidad) {
        if ctl.parametro(direccion, grupo, P_TIPO_GRUPO).is_ok_and(|t| (t & 0xff) as u8 == GRUPO_AUDIO) {
            subsistema = ctl.v12(direccion, grupo, V_LEER_SUBSISTEMA, 0).unwrap_or(0);
            break;
        }
    }
    (vendedor, revision, subsistema)
}

pub fn es_amplificador(identidad: &Identidad) -> bool {
    identidad.bus == Bus::Acpi && identidad.textos.first().is_some_and(|h| AMPLIFICADORES.contains(&h.as_str()))
}

/// El primer códec que no es de vídeo.
pub fn analogico(ctl: &mut Controlador) -> Option<u8> {
    let presentes = ctl.codecs;
    (0..DIRECCIONES)
        .filter(|d| presentes & (1 << d) != 0)
        .find(|d| !matches!(identificar(ctl, *d).0 >> 16, 0 | 0x1002 | 0x10de | 0x8086))
}
