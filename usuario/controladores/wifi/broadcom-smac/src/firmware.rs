//! Qué archivos pide cada tarjeta.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::sonda::{Fase, Visto};

/// Los de las tarjetas de `brcmsmac` vienen con linux-firmware.
pub fn de_brcmsmac() -> Vec<String> {
    ["brcm/bcm43xx-0.fw", "brcm/bcm43xx_hdr-0.fw"].map(String::from).into()
}

/// Los de las antiguas no vienen: se sacan del controlador de Broadcom. Van por
/// la revisión del núcleo 802.11 y la clase de capa física.
pub fn de_b43(v: &Visto) -> Vec<String> {
    let Some(fase) = v.fase else { return Vec::new() };
    let rev = v.revision;
    let micro = match (rev, fase) {
        (5..=10, _) => "ucode5",
        (11 | 12, _) => "ucode11",
        (13, _) => "ucode13",
        (14, _) => "ucode14",
        (15, _) => "ucode15",
        (16..=19 | 23, Fase::N) => "ucode16_mimo",
        (16..=19, Fase::Lp) => "ucode16_lp",
        (22, Fase::N) => "ucode22_mimo",
        (24, Fase::Lcn) => "ucode24_lcn",
        (25 | 28, Fase::N) => "ucode25_mimo",
        _ => return Vec::new(),
    };
    // Los valores iniciales llevan la clase y, a veces, una revisión común.
    let iniciales = match fase {
        Fase::G => match rev {
            5..=10 => Some(("b0g0", 5)),
            13 => Some(("b0g0", 13)),
            _ => None,
        },
        Fase::N => match rev {
            11 | 12 => Some(("n0", 11)),
            16..=18 | 23 => Some(("n0", 16)),
            22 => Some(("n0", 22)),
            24 => Some(("n0", 24)),
            25 | 28 => Some(("n0", 25)),
            _ => None,
        },
        Fase::Lp => match rev {
            13..=15 => Some(("lp0", rev)),
            16..=18 => Some(("lp0", 16)),
            _ => None,
        },
        Fase::Lcn => (rev == 24).then_some(("lcn0", 24)),
    };
    let Some((clase, n)) = iniciales else { return Vec::new() };
    let mut nombres = Vec::from([micro.to_string()]);
    if (5..=10).contains(&rev) {
        nombres.push("pcm5".to_string());
    }
    nombres.push(format!("{clase}initvals{n}"));
    nombres.push(format!("{clase}bsinitvals{n}"));
    nombres.iter().map(|n| format!("b43/{n}.fw")).collect()
}
