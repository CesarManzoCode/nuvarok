//! Quién guarda qué en caché: la tabla PAT (la elige la página) y la tabla MOCS
//! (la elige cada orden). Los búferes se ven desde la pantalla y desde el
//! procesador, que no miran la caché de la gráfica: las páginas van sin caché de
//! último nivel, y la L3 se vacía al acabar cada trabajo. Datos: I-125.

use crate::chip::{Chip, Familia};
use crate::gt::Gt;

const PAT_GEN9: u32 = 0x40e0;
const PAT_XE: u32 = 0x4800;
/// Desde Xe2, las entradas 8 en adelante, la de los servicios de traducción y
/// la de las propias tablas de páginas.
const PAT_XE2_ALTAS: u32 = 0x4848;
const PAT_XE2_ATS: u32 = 0x47fc;
const PAT_XE2_TABLAS: u32 = 0x4820;

const MOCS_DIBUJO: u32 = 0xc800;
const MOCS_VIDEO: [u32; 3] = [0xc900, 0xca00, 0x1_0000];
const MOCS_MEJORA: u32 = 0xcb00;
const MOCS_COPIAS: u32 = 0xcc00;
const MOCS_GLOBAL: u32 = 0x4000;
const MOCS_L3: u32 = 0xb020;

/// El índice de la tabla PAT que no guarda nada en caché.
pub fn pat_sin_cache(chip: &Chip) -> u32 {
    if (1270..2000).contains(&chip.graficos) { 2 } else { 3 }
}

/// Un índice PAT repartido en los bits de una entrada de la PPGTT. `hoja`: es
/// una página de 4 KiB, no una tabla.
pub fn bits_pat(indice: u32, hoja: bool) -> u64 {
    let i = u64::from(indice);
    (i & 1) << 3 | (i >> 1 & 1) << 4 | (i >> 2 & 1) << if hoja { 7 } else { 12 } | (i >> 3 & 1) << 62 | (i >> 4 & 1) << 61
}

/// La entrada MOCS que no guarda nada en caché.
pub fn mocs_sin_cache(chip: &Chip) -> u32 {
    match chip.graficos {
        0..1200 => 0,
        1200..1255 if chip.familia != Familia::Dg1 => 3,
        1200..1270 => 1,
        1270..2000 => 9,
        _ => 3,
    }
}

/// La entrada MOCS con la que calculan los sombreadores: guarda en la L3, que se
/// vacía al acabar, y deja el último nivel a lo que diga la página.
pub fn mocs_calculo(chip: &Chip) -> u32 {
    match chip.graficos {
        0..1100 => 1,
        1100..1255 => 4,
        1255..1270 => 3,
        _ => 1,
    }
}

/// Una entrada de la tabla PAT de Xe2: comprimida, clase de la L3, política de
/// la L3 y de la L4, y coherencia. El bit 10 pide que no se ascienda.
const fn xe2(fija: u32, comprimida: u32, clase: u32, l3: u32, l4: u32, coherencia: u32) -> u32 {
    fija << 10 | comprimida << 9 | clase << 6 | l3 << 4 | l4 << 2 | coherencia
}

const PAT_XE2: [u32; 32] = [
    xe2(0, 0, 0, 0, 3, 0),
    xe2(0, 0, 0, 0, 3, 2),
    xe2(0, 0, 0, 0, 3, 3),
    xe2(0, 0, 0, 3, 3, 0),
    xe2(0, 0, 0, 3, 0, 2),
    xe2(0, 0, 0, 3, 3, 2),
    xe2(1, 0, 0, 1, 3, 0),
    xe2(0, 0, 0, 3, 0, 3),
    xe2(0, 0, 0, 3, 0, 0),
    xe2(0, 1, 0, 0, 3, 0),
    xe2(0, 1, 0, 3, 0, 0),
    xe2(1, 1, 0, 1, 3, 0),
    xe2(0, 1, 0, 3, 3, 0),
    xe2(0, 0, 0, 0, 0, 0),
    xe2(0, 1, 0, 0, 0, 0),
    xe2(1, 1, 0, 1, 1, 0),
    0,
    0,
    0,
    0,
    xe2(0, 0, 1, 0, 3, 0),
    xe2(0, 1, 1, 0, 3, 0),
    xe2(0, 0, 1, 0, 3, 2),
    xe2(0, 0, 1, 0, 3, 3),
    xe2(0, 0, 2, 0, 3, 0),
    xe2(0, 1, 2, 0, 3, 0),
    xe2(0, 0, 2, 0, 3, 2),
    xe2(0, 0, 2, 0, 3, 3),
    xe2(0, 0, 3, 0, 3, 0),
    xe2(0, 1, 3, 0, 3, 0),
    xe2(0, 0, 3, 0, 3, 2),
    xe2(0, 0, 3, 0, 3, 3),
];

/// Pone la tabla PAT de un GT. Hay que estar despierto y sin nada en marcha.
pub fn pat(gt: &Gt, chip: &Chip) {
    // Repetidos en cada rodaja desde DG2, menos en el GT de video.
    let poner = |r: u32, v: u32| if chip.graficos >= 1255 && !gt.medios { gt.escribir_mcr(r, v) } else { gt.escribir(r, v) };
    if chip.graficos >= 2000 {
        for (i, &v) in PAT_XE2.iter().enumerate() {
            let i = i as u32;
            // La 16 comprime en las páginas coherentes; llegó con Xe3.
            let v = if i == 16 && chip.graficos >= 3000 && !gt.medios { xe2(0, 1, 0, 0, 3, 2) } else { v };
            poner(if i < 8 { PAT_XE + 4 * i } else { PAT_XE2_ALTAS + 4 * (i - 8) }, v);
        }
        poner(PAT_XE2_ATS, xe2(0, 0, 0, 0, 3, 3));
        poner(PAT_XE2_TABLAS, xe2(0, 0, 0, 0, 3, 0));
        return;
    }
    if chip.graficos >= 1270 {
        // La política de la L4 (bits 3:2) y la coherencia (1:0).
        for (i, v) in [0, 1 << 2, 3 << 2, 2, 3].into_iter().enumerate() {
            poner(PAT_XE + 4 * i as u32, v);
        }
        return;
    }
    if chip.graficos >= 1200 {
        for (i, v) in [3, 1, 2, 0, 3, 3, 3, 3].into_iter().enumerate() {
            poner(PAT_XE + 4 * i as u32, v);
        }
        return;
    }
    let tabla: [u32; 8] = if chip.es_atom9() {
        // Sin LLC solo cuenta el bit de fisgar.
        [0x40, 0, 0, 0, 0x40, 0x40, 0x40, 0x40]
    } else {
        [0x07, 0x09, 0x03, 0x00, 0x0b, 0x1b, 0x2b, 0x3b]
    };
    if chip.graficos >= 1100 {
        for (i, v) in tabla.into_iter().enumerate() {
            gt.escribir(PAT_GEN9 + 4 * i as u32, v);
        }
    } else {
        for (i, t) in tabla.chunks(4).enumerate() {
            let v = t.iter().rev().fold(0u32, |a, &b| a << 8 | b);
            gt.escribir(PAT_GEN9 + 4 * i as u32, v);
        }
    }
}

/// Una entrada MOCS: índice, lo del último nivel y lo de la L3.
type Mocs = (u8, u32, u16);

const MOCS_GEN9: &[Mocs] = &[(0, 0x9, 0x10), (1, 0x30, 0x30), (2, 0x3b, 0x30), (63, 0x37, 0x10)];
const MOCS_GEN9_ATOM: &[Mocs] = &[(0, 0x9, 0x10), (1, 0x30, 0x30), (2, 0x39, 0x30)];
/// Lo común de gen 11 y 12.
const MOCS_GEN11: &[Mocs] = &[
    (2, 0x37, 0x30),
    (3, 0x5, 0x10),
    (4, 0x5, 0x30),
    (5, 0x37, 0x10),
    (6, 0x17, 0x10),
    (7, 0x17, 0x30),
    (8, 0x27, 0x10),
    (9, 0x27, 0x30),
    (10, 0x77, 0x10),
    (11, 0x77, 0x30),
    (12, 0x57, 0x10),
    (13, 0x57, 0x30),
    (14, 0x67, 0x10),
    (15, 0x67, 0x30),
    (16, 0x4005, 0x10),
    (17, 0x4005, 0x30),
    (18, 0x6_0037, 0x30),
    (19, 0x737, 0x30),
    (20, 0x337, 0x30),
    (21, 0x137, 0x30),
    (22, 0x3b7, 0x30),
    (23, 0x7b7, 0x30),
    (62, 0x37, 0x10),
    (63, 0x37, 0x10),
];
const MOCS_ICL: &[Mocs] = &[(0, 0x5, 0x10), (1, 0, 0x30)];
const MOCS_GEN12: &[Mocs] = &[(48, 0x37, 0x30), (49, 0x5, 0x30), (50, 0x37, 0x10), (51, 0x5, 0x10), (60, 0x37, 0x10), (61, 0x5, 0x30)];
const MOCS_TGL: &[Mocs] = &[(1, 0, 0x10)];
const MOCS_DG1: &[Mocs] = &[
    (1, 0, 0x10),
    (5, 0, 0x30),
    (6, 0, 0x33),
    (7, 0, 0x37),
    (8, 0, 0x3f),
    (48, 0, 0x30),
    (49, 0, 0x10),
    (60, 0, 0x10),
    (61, 0, 0x10),
    (62, 0, 0x10),
    (63, 0, 0x10),
];
const MOCS_DG2: &[Mocs] = &[(0, 0, 0x90), (1, 0, 0xd0), (2, 0, 0x50), (3, 0, 0xb0)];
/// Lo del último nivel aquí es si manda la PAT (bit 8) y la política de la L4.
const MOCS_MTL: &[Mocs] = &[
    (0, 0x000, 0xb0),
    (1, 0x100, 0xb0),
    (2, 0x100, 0x90),
    (3, 0x10c, 0x90),
    (4, 0x100, 0xd0),
    (5, 0x10c, 0xd0),
    (6, 0x100, 0x10),
    (7, 0x10c, 0x10),
    (8, 0x100, 0x50),
    (9, 0x10c, 0x50),
    (14, 0x104, 0xb0),
    (15, 0x100, 0x50),
];
/// Desde Xe2 una sola palabra: manda la PAT (bit 8), L3 (5:4) y L4 (3:2).
const MOCS_XE2: &[Mocs] = &[(0, 0x00c, 0), (1, 0x10c, 0), (2, 0x130, 0), (3, 0x13c, 0), (4, 0x100, 0)];

/// Las tablas de este chip, la entrada que llevan los índices sin usar y
/// cuántas hay.
fn tablas(chip: &Chip) -> ([&'static [Mocs]; 3], u8, u8) {
    match chip.graficos {
        0..1100 if chip.es_atom9() => ([MOCS_GEN9_ATOM, &[], &[]], 1, 64),
        0..1100 => ([MOCS_GEN9, &[], &[]], 1, 64),
        1100..1200 => ([MOCS_GEN11, MOCS_ICL, &[]], 1, 64),
        1200..1255 => match chip.familia {
            Familia::Dg1 => ([MOCS_DG1, &[], &[]], 5, 64),
            Familia::TigerLake | Familia::RocketLake => ([MOCS_GEN11, MOCS_GEN12, MOCS_TGL], 1, 64),
            _ => ([MOCS_GEN11, MOCS_GEN12, &[]], 2, 64),
        },
        // La última es de solo lectura.
        1255..1270 => ([MOCS_DG2, &[], &[]], 3, 63),
        1270..2000 => ([MOCS_MTL, &[], &[]], 1, 16),
        _ => ([MOCS_XE2, &[], &[]], 4, 16),
    }
}

/// Pone la tabla MOCS de un GT. En las que no tienen una global, la de cada
/// motor. Hay que estar despierto; se repite tras reiniciar.
pub fn mocs(gt: &Gt, chip: &Chip) {
    let (grupos, sin_usar, cuantas) = tablas(chip);
    let busca = |i: u8| grupos.iter().flat_map(|g| g.iter()).find(|e| e.0 == i).map(|e| (e.1, e.2));
    let entrada = |i: u8| busca(i).or_else(|| busca(sin_usar)).unwrap_or((0, 0));
    let mcr = chip.graficos >= if gt.medios { 2000 } else { 1255 };
    let poner = |r: u32, v: u32| if mcr { gt.escribir_mcr(r, v) } else { gt.escribir(r, v) };

    let una_por_motor = chip.graficos < 1200;
    for i in 0..cuantas {
        let (valor, _) = entrada(i);
        let d = 4 * u32::from(i);
        if una_por_motor {
            for base in [MOCS_DIBUJO, MOCS_COPIAS, MOCS_MEJORA, MOCS_VIDEO[0], MOCS_VIDEO[1]] {
                gt.escribir(base + d, valor);
            }
            if chip.graficos >= 1100 {
                gt.escribir(MOCS_VIDEO[2] + d, valor);
            }
        } else if chip.familia != Familia::Dg1 && chip.familia != Familia::Dg2 {
            poner(MOCS_GLOBAL + d, valor);
        }
    }
    // La de la L3 lleva dos por registro. Desde Xe2 va en la misma palabra.
    if chip.graficos < 2000 && !gt.medios {
        for i in 0..cuantas.div_ceil(2) {
            let (baja, alta) = (entrada(2 * i).1, entrada(2 * i + 1).1);
            poner(MOCS_L3 + 4 * u32::from(i), u32::from(alta) << 16 | u32::from(baja));
        }
    }
}
