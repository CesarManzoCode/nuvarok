//! El DMA del lado del enlace de HD Audio (los registros `PPLC` de la capacidad
//! de proceso), que el anfitrión programa cuando el audio de un códec pasa por
//! el DSP: el del anfitrión queda para el DSP y este lleva las muestras al códec
//! con la etiqueta de flujo que se le pone a su conversor.

use controlador::Fallo;

use crate::arranque::Capacidades;
use crate::controlador_hda::Controlador;

const PPLC_BASE: usize = 0x10;
const POR_FLUJO: usize = 0x10;
const CTL: usize = 0x00;
const FMT: usize = 0x04;
const CTL_STRST: u32 = 1 << 0;
const CTL_RUN: u32 = 1 << 1;
const CTL_ETIQUETA: u32 = 0xf << 20;
/// En la capacidad multienlace, el enlace de HD Audio y sus salidas válidas.
const ML_LOSIDV: usize = 0x40 + 0x08;

fn registro(ctl: &Controlador, caps: &Capacidades, sd: usize) -> usize {
    let total = ctl.iss + ctl.oss + ctl.bss;
    caps.proceso + PPLC_BASE + POR_FLUJO * total + POR_FLUJO * sd
}

/// Reinicia el flujo de enlace `sd` y le pone etiqueta y formato; no lo echa a
/// andar.
pub fn armar(ctl: &mut Controlador, caps: &Capacidades, sd: usize, etiqueta: u8, formato: u16, salida: bool) -> Result<(), Fallo> {
    let r = registro(ctl, caps, sd);
    if r + POR_FLUJO > ctl.bytes_registros as usize {
        return Err(Fallo::protocolo("los registros del DMA de enlace no caben en el BAR 0"));
    }
    ctl.w32(r + CTL, ctl.r32(r + CTL) & !CTL_RUN);
    ctl.w32(r + CTL, ctl.r32(r + CTL) | CTL_STRST);
    if !ctl.esperar(200, |c| c.r32(r + CTL) & CTL_STRST != 0) {
        return Err(Fallo::plazo("el reinicio del DMA de enlace"));
    }
    ctl.w32(r + CTL, ctl.r32(r + CTL) & !CTL_STRST);
    if !ctl.esperar(200, |c| c.r32(r + CTL) & CTL_STRST == 0) {
        return Err(Fallo::plazo("la salida del reinicio del DMA de enlace"));
    }
    ctl.w32(r + CTL, ctl.r32(r + CTL) & !CTL_ETIQUETA | u32::from(etiqueta) << 20);
    ctl.w16(r + FMT, formato);
    if salida {
        valida(ctl, caps, etiqueta, true);
    }
    Ok(())
}

fn valida(ctl: &Controlador, caps: &Capacidades, etiqueta: u8, si: bool) {
    let Some(ml) = caps.multienlace else { return };
    let bit = 1u16.checked_shl(u32::from(etiqueta)).unwrap_or(0);
    let v = ctl.r16(ml + ML_LOSIDV) & !bit;
    ctl.w16(ml + ML_LOSIDV, v | if si { bit } else { 0 });
}

pub fn correr(ctl: &Controlador, caps: &Capacidades, sd: usize, si: bool) {
    let r = registro(ctl, caps, sd);
    if r + POR_FLUJO <= ctl.bytes_registros as usize {
        ctl.w32(r + CTL, ctl.r32(r + CTL) & !CTL_RUN | if si { CTL_RUN } else { 0 });
    }
}

pub fn soltar(ctl: &Controlador, caps: &Capacidades, sd: usize, etiqueta: u8, salida: bool) {
    correr(ctl, caps, sd, false);
    if salida {
        valida(ctl, caps, etiqueta, false);
    }
}
