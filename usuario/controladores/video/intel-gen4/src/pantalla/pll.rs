//! Los relojes de píxel: los divisores de los DPLL de gen 4 a 7 y el WRPLL de
//! Haswell y Broadwell. Los límites de cada divisor son datos del chip (I-089).

use alloc::format;

use controlador::Fallo;

use crate::chip::{Arquitectura, Chip, Plataforma};

/// Para qué es el reloj: cambia los límites de los divisores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uso {
    Analogico,
    Hdmi,
    Lvds { doble: bool, ensanchado: bool },
}

#[derive(Clone, Copy)]
struct Limites {
    punto: (u32, u32),
    vco: (u32, u32),
    n: (u32, u32),
    m: (u32, u32),
    m1: (u32, u32),
    m2: (u32, u32),
    p: (u32, u32),
    p1: (u32, u32),
    /// Por debajo de este reloj se usa `p2_lento`.
    corte: u32,
    p2_lento: u32,
    p2_rapido: u32,
}

#[allow(clippy::too_many_arguments)]
const fn limites(
    punto: (u32, u32),
    vco: (u32, u32),
    n: (u32, u32),
    m: (u32, u32),
    m1: (u32, u32),
    m2: (u32, u32),
    p: (u32, u32),
    p1: (u32, u32),
    corte: u32,
    p2_lento: u32,
    p2_rapido: u32,
) -> Limites {
    Limites { punto, vco, n, m, m1, m2, p, p1, corte, p2_lento, p2_rapido }
}

const I9_DAC: Limites =
    limites((20000, 400000), (1400000, 2800000), (1, 6), (70, 120), (8, 18), (3, 7), (5, 80), (1, 8), 200000, 10, 5);
const I9_LVDS: Limites =
    limites((20000, 400000), (1400000, 2800000), (1, 6), (70, 120), (8, 18), (3, 7), (7, 98), (1, 8), 112000, 14, 7);
const G4X_DAC: Limites =
    limites((25000, 270000), (1750000, 3500000), (1, 4), (104, 138), (17, 23), (5, 11), (10, 30), (1, 3), 270000, 10, 10);
const G4X_HDMI: Limites =
    limites((22000, 400000), (1750000, 3500000), (1, 4), (104, 138), (16, 23), (5, 11), (5, 80), (1, 8), 165000, 10, 5);
const G4X_LVDS: Limites =
    limites((20000, 115000), (1750000, 3500000), (1, 3), (104, 138), (17, 23), (5, 11), (28, 112), (2, 8), 0, 14, 14);
const G4X_LVDS_DOBLE: Limites =
    limites((80000, 224000), (1750000, 3500000), (1, 3), (104, 138), (17, 23), (5, 11), (14, 42), (2, 6), 0, 7, 7);

const ILK_DAC: Limites =
    limites((25000, 350000), (1760000, 3510000), (1, 5), (79, 127), (12, 22), (5, 9), (5, 80), (1, 8), 225000, 10, 5);
const ILK_LVDS: Limites =
    limites((25000, 350000), (1760000, 3510000), (1, 3), (79, 118), (12, 22), (5, 9), (28, 112), (2, 8), 225000, 14, 14);
const ILK_LVDS_DOBLE: Limites =
    limites((25000, 350000), (1760000, 3510000), (1, 3), (79, 127), (12, 22), (5, 9), (14, 56), (2, 8), 225000, 7, 7);
const ILK_LVDS_100: Limites =
    limites((25000, 350000), (1760000, 3510000), (1, 2), (79, 126), (12, 22), (5, 9), (28, 112), (2, 8), 225000, 14, 14);
const ILK_LVDS_DOBLE_100: Limites =
    limites((25000, 350000), (1760000, 3510000), (1, 3), (79, 126), (12, 22), (5, 9), (14, 42), (2, 6), 225000, 7, 7);

#[derive(Clone, Copy, Debug)]
pub struct Divisores {
    n: u32,
    m1: u32,
    m2: u32,
    m: u32,
    p1: u32,
    p2: u32,
    pub reloj_khz: u32,
}

fn dentro(v: u32, (a, b): (u32, u32)) -> bool {
    v >= a && v <= b
}

fn buscar(l: &Limites, referencia: u32, objetivo: u32, doble: Option<bool>) -> Option<Divisores> {
    let p2 = match doble {
        Some(true) => l.p2_rapido,
        Some(false) => l.p2_lento,
        None if objetivo < l.corte => l.p2_lento,
        None => l.p2_rapido,
    };
    let mut mejor: Option<Divisores> = None;
    for n in l.n.0..=l.n.1 {
        for m1 in l.m1.0..=l.m1.1 {
            for m2 in l.m2.0..=l.m2.1 {
                if m1 <= m2 {
                    continue;
                }
                let m = 5 * (m1 + 2) + (m2 + 2);
                if !dentro(m, l.m) {
                    continue;
                }
                let vco = ((u64::from(referencia) * u64::from(m) + u64::from(n + 2) / 2) / u64::from(n + 2)) as u32;
                if !dentro(vco, l.vco) {
                    continue;
                }
                for p1 in l.p1.0..=l.p1.1 {
                    let p = p1 * p2;
                    let reloj = (vco + p / 2) / p;
                    if !dentro(p, l.p) || !dentro(reloj, l.punto) {
                        continue;
                    }
                    if mejor.is_none_or(|b| reloj.abs_diff(objetivo) < b.reloj_khz.abs_diff(objetivo)) {
                        mejor = Some(Divisores { n, m1, m2, m, p1, p2, reloj_khz: reloj });
                    }
                }
            }
        }
    }
    // Más de medio por ciento de error no lo admite un monitor.
    mejor.filter(|d| d.reloj_khz.abs_diff(objetivo) <= objetivo / 200)
}

/// Los registros de un DPLL.
#[derive(Clone, Copy, Debug)]
pub struct Dpll {
    pub control: u32,
    pub fp: u32,
    pub reloj_khz: u32,
}

const VCO_ENCENDIDO: u32 = 1 << 31;
const ALTA_VELOCIDAD: u32 = 1 << 30;
const SIN_VGA: u32 = 1 << 28;
const MODO_DAC: u32 = 1 << 26;
const MODO_LVDS: u32 = 2 << 26;
const REF_ENSANCHADA: u32 = 3 << 13;
const FP_SINTONIA: u32 = 3 << 22;

/// El DPLL para `objetivo` kHz. `ssc_khz`: la referencia ensanchada de la placa.
pub fn dpll(chip: &Chip, uso: Uso, objetivo: u32, ssc_khz: u32) -> Result<Dpll, Fallo> {
    let pch = chip.arquitectura() == Arquitectura::Pch;
    let g4x = chip.plataforma == Plataforma::G4x;
    let (ensanchado, doble) = match uso {
        Uso::Lvds { doble, ensanchado } => (ensanchado, Some(doble)),
        _ => (false, None),
    };
    let referencia = if ensanchado {
        ssc_khz
    } else if pch {
        120_000
    } else {
        96_000
    };
    let l = if pch {
        match uso {
            Uso::Lvds { doble: true, .. } if referencia == 100_000 => &ILK_LVDS_DOBLE_100,
            Uso::Lvds { doble: true, .. } => &ILK_LVDS_DOBLE,
            Uso::Lvds { .. } if referencia == 100_000 => &ILK_LVDS_100,
            Uso::Lvds { .. } => &ILK_LVDS,
            _ => &ILK_DAC,
        }
    } else {
        match (g4x, uso) {
            (true, Uso::Lvds { doble: true, .. }) => &G4X_LVDS_DOBLE,
            (true, Uso::Lvds { .. }) => &G4X_LVDS,
            (true, Uso::Hdmi) => &G4X_HDMI,
            (true, Uso::Analogico) => &G4X_DAC,
            (false, Uso::Lvds { .. }) => &I9_LVDS,
            (false, _) => &I9_DAC,
        }
    };
    let d = buscar(l, referencia, objetivo, doble)
        .ok_or_else(|| Fallo::no_soportado(&format!("un reloj de píxel de {} kHz (referencia {} kHz)", objetivo, referencia)))?;

    let lvds = matches!(uso, Uso::Lvds { .. });
    let mut control = VCO_ENCENDIDO | if lvds { MODO_LVDS } else { MODO_DAC };
    let p1 = 1u32 << (d.p1 - 1);
    control |= p1 << 16;
    if d.p2 == 5 || d.p2 == 7 {
        control |= 1 << 24;
    }
    if ensanchado {
        control |= REF_ENSANCHADA;
    }
    let mut fp = d.n << 16 | d.m1 << 8 | d.m2;
    if pch {
        // El segundo juego (FPA1) lleva lo mismo.
        control |= p1;
        if uso == Uso::Hdmi || chip.tuberias() == 3 {
            control |= ALTA_VELOCIDAD;
        }
        let factor = if lvds && ((ensanchado && ssc_khz == 100_000) || (chip.plataforma == Plataforma::Ironlake && doble == Some(true))) {
            25
        } else {
            21
        };
        if d.m < factor * d.n {
            fp |= FP_SINTONIA;
        }
    } else {
        control |= SIN_VGA | 6 << 9;
        if g4x {
            control |= p1;
        }
        if uso == Uso::Hdmi {
            control |= ALTA_VELOCIDAD;
        }
    }
    Ok(Dpll { control, fp, reloj_khz: d.reloj_khz })
}

/// Los divisores fijos del DPLL bajo un puerto DisplayPort de gen 4 a 7, cuyo
/// enlace va a 162 000 o 270 000.
pub fn dpll_dp(chip: &Chip, simbolo_khz: u32) -> Result<Dpll, Fallo> {
    let pch = chip.arquitectura() == Arquitectura::Pch;
    // (p1, n, m1, m2); p2 siempre es 10.
    let (p1, n, m1, m2): (u32, u32, u32, u32) = match (pch, simbolo_khz) {
        (false, 162_000) => (2, 2, 23, 8),
        (false, 270_000) => (1, 1, 14, 2),
        (true, 162_000) => (2, 1, 12, 9),
        (true, 270_000) => (1, 2, 14, 8),
        _ => return Err(Fallo::no_soportado(&format!("un enlace DisplayPort a {} kHz", simbolo_khz))),
    };
    let campo = 1u32 << (p1 - 1);
    let mut control = VCO_ENCENDIDO | ALTA_VELOCIDAD | MODO_DAC | campo << 16;
    if pch {
        control |= campo;
    } else {
        control |= SIN_VGA | 6 << 9 | campo;
    }
    Ok(Dpll { control, fp: n << 16 | m1 << 8 | m2, reloj_khz: simbolo_khz })
}

// --- WRPLL de Haswell y Broadwell -----------------------------------------------------------

/// En unidades de 100 MHz; las cuentas van como las pide el chip (I-089).
const LC: u64 = 2700;
const LC_2K: u64 = LC * 2000;

/// Cuánto error se acepta antes de preferir un VCO más alto, según el reloj en Hz.
fn margen(hz: u64) -> u64 {
    match hz {
        25_175_000 | 25_200_000 | 27_000_000 | 27_027_000 | 37_762_500 | 37_800_000 | 40_500_000 | 40_541_000
        | 54_000_000 | 54_054_000 | 59_341_000 | 59_400_000 | 72_000_000 | 74_176_000 | 74_250_000 | 81_000_000
        | 81_081_000 | 89_012_000 | 89_100_000 | 108_000_000 | 108_108_000 | 111_264_000 | 111_375_000
        | 148_352_000 | 148_500_000 | 162_000_000 | 162_162_000 | 222_525_000 | 222_750_000 | 296_703_000
        | 297_000_000 => 0,
        233_500_000 | 245_250_000 | 247_750_000 | 253_250_000 | 298_000_000 => 1500,
        169_128_000 | 169_500_000 | 179_500_000 | 202_000_000 => 2000,
        256_250_000 | 262_500_000 | 270_000_000 | 272_500_000 | 273_750_000 | 280_750_000 | 281_250_000
        | 286_000_000 | 291_750_000 => 4000,
        267_250_000 | 268_500_000 => 5000,
        _ => 1000,
    }
}

/// El valor de WRPLL_CTL para un reloj de HDMI de `khz`.
pub fn wrpll(khz: u32) -> Result<u32, Fallo> {
    if !(25_000..=300_000).contains(&khz) {
        return Err(Fallo::no_soportado(&format!("un reloj HDMI de {} kHz", khz)));
    }
    let hz = u64::from(khz) * 1000;
    let doble = hz / 100;
    let presupuesto = margen(hz);
    // (p, n2, r2)
    let mut mejor: Option<(u64, u64, u64)> = None;
    if doble == 5_400_000 {
        mejor = Some((1, 2, 2));
    } else {
        // La referencia (2700/r) va de 48 a 400 y el VCO de 2400 a 4800.
        for r2 in (LC * 2 / 400 + 1)..=(LC * 2 / 48) {
            for n2 in (2400 * r2 / LC + 1)..=(4800 * r2 / LC) {
                for p in (2..=64u64).step_by(2) {
                    let Some((bp, bn, br)) = mejor else {
                        mejor = Some((p, n2, r2));
                        continue;
                    };
                    let a = doble * presupuesto * p * r2;
                    let b = doble * presupuesto * bp * br;
                    let error = (doble * p * r2).abs_diff(LC_2K * n2);
                    let error_mejor = (doble * bp * br).abs_diff(LC_2K * bn);
                    let c = 1_000_000 * error;
                    let d = 1_000_000 * error_mejor;
                    let gana = if a < c && b < d {
                        bp * br * error < p * r2 * error_mejor
                    } else if a >= c && b < d {
                        true
                    } else if a >= c && b >= d {
                        n2 * br * br > bn * r2 * r2
                    } else {
                        false
                    };
                    if gana {
                        mejor = Some((p, n2, r2));
                    }
                }
            }
        }
    }
    let (p, n2, r2) = mejor.ok_or_else(|| Fallo::no_soportado(&format!("un reloj HDMI de {} kHz", khz)))?;
    // Encendido, referencia LCPLL, y los tres divisores.
    Ok(1 << 31 | 3 << 28 | (n2 as u32) << 16 | (p as u32) << 8 | r2 as u32)
}
