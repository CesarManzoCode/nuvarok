//! Los registros de tiempos de una tubería y la espera del blanqueo.

use biblioteca::tiempo::Instante;
use controlador::familias::video::tipos::Modo;
use controlador::{Fallo, espera};

use crate::chip::Chip;
use crate::mmio::Mmio;

// Dentro del bloque del transcodificador.
const HTOTAL: usize = 0x00;
const HBLANK: usize = 0x04;
const HSYNC: usize = 0x08;
const VTOTAL: usize = 0x0c;
const VBLANK: usize = 0x10;
const VSYNC: usize = 0x14;
pub const PIPESRC: usize = 0x1c;
const VSYNCSHIFT: usize = 0x28;

// Dentro del bloque de la tubería.
const PIPEDSL: usize = 0x00;
pub const PIPECONF: usize = 0x08;
pub const PIPECONF_ENCENDER: u32 = 1 << 31;
pub const PIPECONF_ENCENDIDA: u32 = 1 << 30;

fn par(bajo: u32, alto: u32) -> u32 {
    (alto.saturating_sub(1)) << 16 | bajo.saturating_sub(1)
}

/// Los tiempos del modo en el bloque `base`.
pub fn escribir(regs: &Mmio, base: usize, m: &Modo) {
    regs.escribir(base + HTOTAL, par(m.ancho, m.h_total));
    regs.escribir(base + HBLANK, par(m.ancho, m.h_total));
    regs.escribir(base + HSYNC, par(m.h_sinc_inicio, m.h_sinc_fin));
    // Entrelazado, el chip añade él las dos medias líneas.
    let v_total = if m.entrelazado { m.v_total.saturating_sub(1) } else { m.v_total };
    regs.escribir(base + VTOTAL, par(m.alto, v_total));
    regs.escribir(base + VBLANK, par(m.alto, v_total));
    regs.escribir(base + VSYNC, par(m.v_sinc_inicio, m.v_sinc_fin));
}

/// Dónde cae la sincronía vertical del segundo campo (0 en progresivo). Un
/// SDVO la quiere a media línea.
pub fn corrimiento(regs: &Mmio, base: usize, m: &Modo, sdvo: bool) {
    let v = if !m.entrelazado {
        0
    } else if sdvo {
        m.h_total.saturating_sub(1) / 2
    } else {
        let media = m.h_total / 2;
        if m.h_sinc_inicio >= media { m.h_sinc_inicio - media } else { (m.h_sinc_inicio + m.h_total).saturating_sub(media) }
    };
    regs.escribir(base + VSYNCSHIFT, v);
}

/// Los tiempos que hay puestos, sin el reloj (que se mide aparte). Las
/// polaridades van en el puerto y no aquí.
pub fn leer(regs: &Mmio, base: usize) -> Modo {
    let dos = |r: usize| {
        let v = regs.leer(base + r);
        ((v & 0xffff) + 1, (v >> 16) + 1)
    };
    let (ancho, h_total) = dos(HTOTAL);
    let (h_sinc_inicio, h_sinc_fin) = dos(HSYNC);
    let (alto, v_total) = dos(VTOTAL);
    let (v_sinc_inicio, v_sinc_fin) = dos(VSYNC);
    Modo {
        ancho,
        alto,
        h_total,
        h_sinc_inicio,
        h_sinc_fin,
        v_total,
        v_sinc_inicio,
        v_sinc_fin,
        ..Modo::default()
    }
}

pub fn fuente(regs: &Mmio, chip: &Chip, t: usize) -> (u32, u32) {
    let v = regs.leer(chip.transcodificador(t) + PIPESRC);
    ((v >> 16) + 1, (v & 0xffff) + 1)
}

pub fn fijar_fuente(regs: &Mmio, chip: &Chip, t: usize, ancho: u32, alto: u32) {
    regs.escribir(chip.transcodificador(t) + PIPESRC, (ancho.saturating_sub(1)) << 16 | alto.saturating_sub(1));
}

/// La línea que se está barriendo en la tubería.
fn linea(regs: &Mmio, chip: &Chip, t: usize) -> u32 {
    regs.leer(chip.tuberia(t) + PIPEDSL) & 0x000f_ffff
}

/// Espera a que empiece el próximo blanqueo de la tubería.
pub fn esperar_blanqueo(regs: &Mmio, chip: &Chip, t: usize, alto: u32) -> Result<Instante, Fallo> {
    let fuera = espera::hasta(100_000, || linea(regs, chip, t) < alto);
    let dentro = fuera && espera::hasta(100_000, || linea(regs, chip, t) >= alto);
    if dentro {
        return Ok(Instante::ahora());
    }
    Err(Fallo::plazo(&alloc::format!(
        "la tubería {} no llega a su blanqueo (línea {}, alto {})",
        t,
        linea(regs, chip, t),
        alto
    )))
}

/// El reloj de píxel en kHz de una tubería en marcha, por lo que tarda un
/// cuadro. Sirve igual venga del reloj que venga.
pub fn medir_reloj(regs: &Mmio, chip: &Chip, t: usize, m: &Modo) -> Result<u32, Fallo> {
    let a = esperar_blanqueo(regs, chip, t, m.alto)?;
    let b = esperar_blanqueo(regs, chip, t, m.alto)?;
    let ns = (b.como_ns() - a.como_ns()).max(1) as u64;
    Ok((u64::from(m.h_total) * u64::from(m.v_total) * 1_000_000 / ns).min(u64::from(u32::MAX)) as u32)
}
