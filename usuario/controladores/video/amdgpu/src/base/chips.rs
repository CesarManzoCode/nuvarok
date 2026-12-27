//! Los chips que maneja el módulo: cómo se llama cada uno según la versión de
//! su bloque de gráficos y, para los anteriores a la tabla de descubrimiento
//! (Vega 10, 12 y 20, Raven, Picasso y Raven 2), sus bloques y sus bases, que
//! son fijas. Datos: `docs/investigacion/externa/I-087.md`.

use alloc::string::String;
use alloc::vec::Vec;

use super::descubrimiento::{Ip, Tabla};
use super::registros::Mmio;
use crate::interfaz::{Bloque, R, Registros};

/// Renoir y Lucienne: los mismos bloques que Cezanne con otro microcódigo.
pub const RENOIR: u16 = 0x1636;
pub const LUCIENNE: u16 = 0x164c;
/// La otra integrada que usa el microcódigo de Cezanne (Barceló).
pub const BARCELO: u16 = 0x15e7;

const RAVEN: u16 = 0x15dd;
const PICASSO: u16 = 0x15d8;
/// Palabra absoluta de RCC_DEV0_EPF0_STRAP0 (NBIF, segmento 2) y su revisión
/// (bits 27:24): desde 8, un Raven es Raven 2.
const TIRAS: u32 = 0xd20 + 0x0f;

pub type Version = (u8, u8, u8);

/// Las integradas con los bloques exactos que maneja el camino de Cezanne.
pub fn como_cezanne(aparato: u16) -> bool {
    matches!(aparato, super::aparato::CEZANNE | BARCELO | RENOIR | LUCIENNE)
}

/// El prefijo del microcódigo de esas integradas.
pub fn prefijo_cezanne(aparato: u16) -> &'static str {
    match aparato {
        RENOIR | LUCIENNE => "renoir",
        _ => "green_sardine",
    }
}

/// Un chip reconocido.
#[derive(Clone, Copy)]
pub struct Chip {
    pub nombre: &'static str,
    /// Es parte de un procesador: su memoria de video es de la del sistema.
    pub integrada: bool,
}

/// El chip según la versión del bloque de gráficos.
pub fn reconocer(gc: Version) -> Option<Chip> {
    let (nombre, integrada) = match gc {
        (9, 0, 1) => ("Vega 10", false),
        (9, 2, 1) => ("Vega 12", false),
        (9, 4, 0) => ("Vega 20", false),
        (9, 1, 0) => ("Raven o Picasso", true),
        (9, 2, 2) => ("Raven 2", true),
        (9, 3, 0) => ("Renoir o Cezanne", true),
        (10, 1, 10) => ("Navi 10", false),
        (10, 1, 1) => ("Navi 14", false),
        (10, 1, 2) => ("Navi 12", false),
        (10, 3, 0) => ("Navi 21", false),
        (10, 3, 2) => ("Navi 22", false),
        (10, 3, 4) => ("Navi 23", false),
        (10, 3, 5) => ("Navi 24", false),
        (10, 3, 1) => ("Van Gogh", true),
        (10, 3, 3) => ("Rembrandt", true),
        (10, 3, 6) => ("Raphael", true),
        (10, 3, 7) => ("Mendocino", true),
        (11, 0, 0) => ("Navi 31", false),
        (11, 0, 2) => ("Navi 33", false),
        (11, 0, 3) => ("Navi 32", false),
        (11, 0, 1) => ("Phoenix", true),
        (11, 0, 4) => ("Hawk Point", true),
        (11, 5, 0) => ("Strix", true),
        (11, 5, 1) => ("Strix Halo", true),
        (11, 5, 2 | 3) => ("Krackan", true),
        (12, 0, 0) => ("Navi 44", false),
        (12, 0, 1) => ("Navi 48", false),
        _ => return None,
    };
    Some(Chip { nombre, integrada })
}

/// Versión de un bloque de un chip sin tabla, y su identificador de hardware.
type Fija = (u16, Version);

const VEGA10: [Fija; 14] = [
    (11, (9, 0, 1)),
    (34, (9, 0, 0)),
    (35, (9, 0, 0)),
    (40, (4, 0, 0)),
    (41, (4, 0, 0)),
    (42, (4, 0, 0)),
    (43, (4, 0, 0)),
    (108, (6, 1, 0)),
    (255, (9, 0, 0)),
    (1, (9, 0, 0)),
    (3, (9, 0, 0)),
    (4, (9, 0, 0)),
    (12, (7, 0, 0)),
    (271, (12, 0, 0)),
];
const VEGA12: [Fija; 14] = [
    (11, (9, 2, 1)),
    (34, (9, 3, 0)),
    (35, (9, 3, 0)),
    (40, (4, 0, 1)),
    (41, (4, 0, 1)),
    (42, (4, 0, 1)),
    (43, (4, 0, 1)),
    (108, (6, 2, 0)),
    (255, (9, 0, 0)),
    (1, (9, 0, 0)),
    (3, (9, 0, 0)),
    (4, (9, 0, 1)),
    (12, (7, 0, 0)),
    (271, (12, 0, 1)),
];
const VEGA20: [Fija; 14] = [
    (11, (9, 4, 0)),
    (34, (9, 4, 0)),
    (35, (9, 4, 0)),
    (40, (4, 2, 0)),
    (41, (4, 2, 0)),
    (42, (4, 2, 0)),
    (43, (4, 2, 0)),
    (108, (7, 4, 0)),
    (255, (11, 0, 2)),
    (1, (11, 0, 2)),
    (3, (11, 0, 2)),
    (4, (11, 0, 2)),
    (12, (7, 2, 0)),
    (271, (12, 1, 0)),
];
const RAVEN1: [Fija; 13] = [
    (11, (9, 1, 0)),
    (34, (9, 1, 0)),
    (35, (9, 1, 0)),
    (40, (4, 1, 0)),
    (41, (4, 1, 0)),
    (42, (4, 1, 0)),
    (12, (1, 0, 0)),
    (108, (7, 0, 0)),
    (255, (10, 0, 0)),
    (1, (10, 0, 0)),
    (3, (10, 0, 0)),
    (4, (10, 0, 0)),
    (271, (1, 0, 0)),
];
const RAVEN2: [Fija; 13] = [
    (11, (9, 2, 2)),
    (34, (9, 2, 0)),
    (35, (9, 2, 0)),
    (40, (4, 1, 1)),
    (41, (4, 1, 1)),
    (42, (4, 1, 1)),
    (12, (1, 0, 1)),
    (108, (7, 0, 1)),
    (255, (10, 0, 1)),
    (1, (10, 0, 1)),
    (3, (10, 1, 0)),
    (4, (10, 0, 1)),
    (271, (1, 0, 1)),
];

/// Las bases de cada bloque, en palabras. Son las mismas en los cinco, salvo
/// SDMA1 y SMUIO en Vega 20.
fn bases(identificador: u16, vega20: bool) -> &'static [u32] {
    match (identificador, vega20) {
        (11, _) => &[0x2000, 0xa000],
        (34, _) => &[0x1_a000],
        (35, _) => &[0xc20],
        (40, _) => &[0x10a0],
        (41, _) => &[0xf20],
        (42, _) => &[0x1260],
        (43, false) => &[0x1460],
        (43, true) => &[0x1860],
        (12, _) => &[0x7800, 0x7e00],
        (108, _) => &[0, 0x14, 0xd20, 0x1_0400],
        (255 | 1, _) => &[0x1_6000],
        (3, _) => &[0x1_6600],
        (4, false) => &[0x1_6800],
        (4, true) => &[0x1_6800, 0x1_6a00],
        (271, _) => &[0x12, 0xc0, 0x34c0],
        _ => &[],
    }
}

/// Los bloques de un chip anterior a la tabla de descubrimiento, o `None` si
/// el aparato trae la suya.
pub fn sin_tabla(regs: &Mmio, aparato: u16) -> Option<&'static [Fija]> {
    match aparato {
        0x6860..=0x6864 | 0x6867..=0x686f | 0x687f => Some(&VEGA10),
        0x69a0..=0x69a3 | 0x69af => Some(&VEGA12),
        0x66a0..=0x66a4 | 0x66a7 | 0x66af => Some(&VEGA20),
        RAVEN | PICASSO => {
            let revision = regs.leer_absoluto(TIRAS) >> 24 & 0xf;
            Some(if revision >= 8 { &RAVEN2 } else { &RAVEN1 })
        }
        _ => None,
    }
}

/// La tabla de bloques de la gráfica: la que trae o, si es anterior, la fija.
pub fn tabla(regs: &Mmio, bar0: &super::Mapa, aparato: u16) -> R<Tabla> {
    let Some(fijas) = sin_tabla(regs, aparato) else { return Tabla::leer_general(regs, bar0) };
    let vega20 = core::ptr::eq(fijas, &VEGA20[..]);
    let ips: Vec<Ip> = fijas
        .iter()
        .map(|&(identificador, version)| Ip { identificador, instancia: 0, version, bases: bases(identificador, vega20).to_vec() })
        .collect();
    let video = super::descubrimiento::memoria_de_video(regs)?;
    Ok(Tabla { ips, crudo: Vec::new(), video, origen: String::from("los datos fijos de su generación (no trae tabla)") })
}

/// De dónde se lee la base de la memoria de video en el espacio de la gráfica
/// (MC_VM_FB_LOCATION_BASE o MMMC_VM_FB_LOCATION_BASE), segmento 0 del MMHUB.
pub fn registro_base_video(mmhub: Version) -> Option<u32> {
    Some(match mmhub {
        (9, 0..=4, _) => 0x82c,
        (2, 0 | 1, _) | (3, 0, 2) => 0x86c,
        (2, 3 | 4, _) | (3, 0, 0 | 1) => 0x8ec,
        (3, 3, _) => 0x9ec,
        (4, 1, 0) => 0x554,
        _ => return None,
    })
}

/// Índice y dato de la ROM del BIOS (SMUIO, segmento 0). Las integradas no la
/// tienen; de las versiones que no están no se conoce.
pub fn registros_rom(smuio: Version) -> Option<(u32, u32)> {
    Some(match smuio {
        (9, 0, 0 | 1) => (0x28, 0x29),
        (11, 0, 0 | 2 | 3 | 4 | 7 | 8) | (13, 0, 6 | 8) | (14, 0, 2) => (0xe4, 0xe5),
        (11, 0, 6 | 10 | 11) | (13, 0, 1 | 2 | 9 | 10) => (0xe5, 0xe6),
        _ => return None,
    })
}

/// Si el HDP de esta versión tiene invalidación por registro. Desde la 5.2
/// basta con vaciarlo.
pub fn hdp_invalida(tabla: &Tabla) -> bool {
    tabla.version(Bloque::Hdp).is_some_and(|v| v < (5, 2, 0))
}
