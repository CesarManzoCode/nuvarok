//! La frecuencia variable (Adaptive-Sync, desde Tiger Lake): el blanqueo
//! vertical se estira hasta que llega otra imagen, entre las líneas del modo y
//! las de la frecuencia mínima del monitor.

use controlador::fallo::Fallo;
use controlador::familias::video::Modo;

use crate::chip::Chip;
use crate::mmio::Mmio;

// Respecto de la base del transcodificador.
const CTL: u32 = 0x420;
const VMAX: u32 = 0x424;
const ESTADO: u32 = 0x42c;
const VMIN: u32 = 0x434;
const LINEA_DE_ENTREGA: u32 = 0x438;
const EMPUJE: u32 = 0xa70;

const CTL_ENCENDIDO: u32 = 1 << 31;
const CTL_SIN_CORRIMIENTO: u32 = 1 << 30;
const CTL_LINEA: u32 = 1 << 29;
const CTL_LLENADO_A_MANO: u32 = 1;
const ESTADO_EN_MARCHA: u32 = 1 << 27;
const EMPUJE_ENCENDIDO: u32 = 1 << 31;
const EMPUJAR: u32 = 1 << 30;
const EMPUJE_PSR: u32 = 1 << 16;

pub fn hay(chip: &Chip) -> bool {
    chip.pantalla >= 12
}

/// Las líneas del cuadro (la más corta y la más larga) con las que el monitor,
/// que admite de `minimo_hz` a `maximo_hz`, puede mostrar `modo`.
pub fn limites(modo: &Modo, minimo_hz: u32, maximo_hz: u32) -> Option<(u32, u32)> {
    if maximo_hz.saturating_sub(minimo_hz) <= 10 || minimo_hz == 0 {
        return None;
    }
    let por_segundo = u64::from(modo.reloj_khz) * 1000;
    let vmax = por_segundo / (u64::from(modo.h_total.max(1)) * u64::from(minimo_hz));
    let vmax = vmax.min(0xf_ffff) as u32;
    (vmax > modo.v_total).then_some((modo.v_total, vmax))
}

/// La parte del blanqueo que la tubería usa para llenarse.
fn margen(chip: &Chip, modo: &Modo) -> u32 {
    let blanqueo = modo.v_total.saturating_sub(modo.alto).saturating_sub(1);
    if chip.pantalla >= 13 { blanqueo.min(0xffff) } else { blanqueo.min(257) }
}

fn control(chip: &Chip, modo: &Modo) -> u32 {
    let g = margen(chip, modo);
    match chip.pantalla {
        14.. => CTL_LINEA | g,
        13 => CTL_SIN_CORRIMIENTO | CTL_LINEA | g,
        // Antes, el margen va como líneas de llenado (dos menos).
        _ => CTL_SIN_CORRIMIENTO | CTL_LINEA | (g.saturating_sub(2) & 0xff) << 3 | CTL_LLENADO_A_MANO,
    }
}

/// Con la salida ya encendida.
pub fn encender(m: &Mmio, chip: &Chip, trans: u32, modo: &Modo, limites: (u32, u32)) {
    let (vmin, vmax) = limites;
    // Antes de Alder Lake el mínimo va una línea por debajo del punto de
    // entrega.
    let corrimiento = u32::from(chip.pantalla < 13);
    m.escribir(trans + VMIN, vmin.saturating_sub(corrimiento + 1));
    m.escribir(trans + VMAX, vmax.saturating_sub(1));
    m.escribir(trans + LINEA_DE_ENTREGA, vmin.saturating_sub(1));
    let psr = if chip.pantalla >= 20 { EMPUJE_PSR } else { 0 };
    m.escribir(trans + EMPUJE, EMPUJE_ENCENDIDO | psr);
    m.escribir(trans + CTL, CTL_ENCENDIDO | control(chip, modo));
    empujar(m, chip, trans);
}

/// Que el cuadro en curso termine ya: hay una imagen nueva.
pub fn empujar(m: &Mmio, chip: &Chip, trans: u32) {
    let psr = if chip.pantalla >= 20 { EMPUJE_PSR } else { 0 };
    m.escribir(trans + EMPUJE, EMPUJE_ENCENDIDO | EMPUJAR | psr);
}

pub fn apagar(m: &Mmio, chip: &Chip, trans: u32, modo: &Modo) -> Result<(), Fallo> {
    if m.leer(trans + CTL) & CTL_ENCENDIDO == 0 {
        return Ok(());
    }
    m.escribir(trans + CTL, control(chip, modo));
    m.esperar("la frecuencia variable no se detuvo", trans + ESTADO, ESTADO_EN_MARCHA, 0, 1_000_000)?;
    m.cambiar(trans + EMPUJE, EMPUJE_ENCENDIDO, 0);
    m.escribir(trans + CTL, 0);
    Ok(())
}
