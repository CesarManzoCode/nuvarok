//! Los PLL de píxel: con qué divisores se llega a un reloj y qué PLL toca a
//! cada tubería. El reloj que sale es
//! `referencia · multiplicador / (referencia_div · posterior)`, con el
//! multiplicador en décimas.

use crate::chip::{Chip, Dce, Familia};
use crate::tablas::{Relojes, codificador};

/// Los PLL, con los números que entienden las órdenes del BIOS.
pub const PPLL1: u8 = 0;
pub const PPLL2: u8 = 1;
pub const PPLL0: u8 = 2;
/// DisplayPort en Polaris: un divisor digital del reloj de referencia.
pub const DP_DTO: u8 = 11;
/// El primero de los seis PLL de los PHY de Polaris.
pub const COMBOPHY0: u8 = 20;
/// Sin PLL: el enlace toma un reloj externo.
pub const NINGUNO: u8 = 0xff;

const POSTERIOR: (u32, u32) = (2, 0x7f);
const REFERENCIA: (u32, u32) = (2, 0x3ff);
/// Multiplicador en décimas.
const MULTIPLICADOR: (u64, u64) = (40, 40_950);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divisores {
    pub referencia: u32,
    pub multiplicador: u32,
    /// Las décimas del multiplicador.
    pub fraccion: u32,
    pub posterior: u32,
    /// El reloj que de verdad sale, en kHz.
    pub reloj_khz: u32,
}

/// Lo que ya pide la orden `AdjustDisplayPll` del BIOS, si pide algo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Exigido {
    pub referencia: Option<u32>,
    pub posterior: Option<u32>,
}

/// Los divisores que más se acercan a `objetivo_khz`. Entre los empatados, el
/// oscilador más alto y la referencia más chica.
pub fn calcular(objetivo_khz: u32, relojes: &Relojes, familia: Familia, exigido: Exigido) -> Option<Divisores> {
    if objetivo_khz == 0 || relojes.referencia_khz == 0 {
        return None;
    }
    let objetivo = u64::from(objetivo_khz);
    let referencia_khz = u64::from(relojes.referencia_khz);
    // Cuánto admite el producto de los dos divisores de salida.
    let tope = if familia == Familia::Si { 100 } else { 128 };
    let (post_min, post_max) = match exigido.posterior {
        Some(p) => (p.max(1), p.max(1)),
        None => {
            let min = u64::from(relojes.pll_salida_min_khz).div_ceil(objetivo);
            let max = u64::from(relojes.pll_salida_max_khz) / objetivo;
            (
                u32::try_from(min).ok()?.max(POSTERIOR.0),
                u32::try_from(max).unwrap_or(u32::MAX).min(POSTERIOR.1),
            )
        }
    };
    let mut mejor: Option<(u64, Divisores)> = None;
    for posterior in post_min..=post_max {
        let (ref_min, ref_max) = match exigido.referencia {
            Some(r) => (r.max(1), r.max(1)),
            None => (REFERENCIA.0, (tope / posterior).clamp(REFERENCIA.0, REFERENCIA.1)),
        };
        for div in ref_min..=ref_max {
            // La entrada del comparador de fase tiene sus límites.
            let fase = referencia_khz / u64::from(div);
            if exigido.referencia.is_none()
                && (fase < u64::from(relojes.pll_entrada_min_khz)
                    || (relojes.pll_entrada_max_khz != 0 && fase > u64::from(relojes.pll_entrada_max_khz)))
            {
                continue;
            }
            let salida = u64::from(div).checked_mul(u64::from(posterior))?;
            let decimas = (objetivo.checked_mul(10)?.checked_mul(salida)? + referencia_khz / 2) / referencia_khz;
            if decimas < MULTIPLICADOR.0 || decimas > MULTIPLICADOR.1 {
                continue;
            }
            // Las fracciones chicas con multiplicadores chicos tiemblan.
            let fraccion = decimas % 10;
            if fraccion != 0 && decimas < (9 - fraccion) * 20 + 60 {
                continue;
            }
            let sale = referencia_khz * decimas / (salida * 10);
            let error = sale.abs_diff(objetivo);
            let mejora = match &mejor {
                None => true,
                Some((e, d)) => error < *e || (error == *e && posterior > d.posterior),
            };
            if mejora {
                let divisores = Divisores {
                    referencia: div,
                    multiplicador: u32::try_from(decimas / 10).ok()?,
                    fraccion: fraccion as u32,
                    posterior,
                    reloj_khz: u32::try_from(sale).ok()?,
                };
                mejor = Some((error, divisores));
            }
        }
    }
    mejor.map(|(_, d)| d)
}

/// Otra tubería encendida, para repartir los PLL.
#[derive(Clone, Copy, Debug)]
pub struct EnUso {
    pub pll: u8,
    pub dp: bool,
    pub reloj_khz: u32,
}

/// El PLL para una salida, o `None` si no queda ninguno libre.
pub fn elegir(
    chip: Chip,
    dce: Dce,
    dp: bool,
    reloj_khz: u32,
    codificador_id: u8,
    enlace_b: bool,
    relojes: &Relojes,
    en_uso: &[EnUso],
) -> Option<u8> {
    if dce == Dce::V112 {
        if dp {
            return Some(DP_DTO);
        }
        let base = match codificador_id {
            codificador::UNIPHY => 0,
            codificador::UNIPHY1 => 2,
            codificador::UNIPHY2 => 4,
            _ => return None,
        };
        return Some(COMBOPHY0 + base + u8::from(enlace_b));
    }
    if dp {
        if relojes.dp_externo_khz != 0 {
            return Some(NINGUNO);
        }
        // DCE6 da DisplayPort desde el PLL de la pantalla; los otros comparten
        // uno entre todas las salidas DisplayPort.
        if dce == Dce::V6 {
            return Some(PPLL0);
        }
        if let Some(otro) = en_uso.iter().find(|u| u.dp && u.pll != NINGUNO) {
            return Some(otro.pll);
        }
    } else if let Some(otro) = en_uso.iter().find(|u| !u.dp && u.reloj_khz == reloj_khz && u.pll != NINGUNO) {
        return Some(otro.pll);
    }
    let candidatos: &[u8] = match (dce, chip) {
        (Dce::V6, _) | (_, Chip::Kabini | Chip::Mullins) => &[PPLL2, PPLL1],
        (Dce::V11, _) if chip.integrada() => &[PPLL1, PPLL0],
        _ => &[PPLL2, PPLL1, PPLL0],
    };
    candidatos.iter().copied().find(|c| en_uso.iter().all(|u| u.pll != *c))
}
