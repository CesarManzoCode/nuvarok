//! Las órdenes de MFX que comparten las normas: modo de la tubería, superficie,
//! direcciones de búferes y matrices de cuantización.

use super::lote::{Lote, cabecera, direccion};
use super::superficie::Forma;
use crate::chip::Chip;

pub(crate) const MPEG2: u32 = 0;
pub(crate) const AVC: u32 = 2;
pub(crate) const JPEG: u32 = 3;
pub(crate) const VP8: u32 = 5;

/// El orden en zigzag de un bloque de 8×8: el sitio en filas de cada entrada.
#[rustfmt::skip]
pub(crate) const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// `MFX_WAIT`: las órdenes anteriores acaban antes de seguir.
pub(crate) const MFX_WAIT: u32 = 0x6800_0100;
const MI_FORCE_WAKEUP: u32 = 0x1d << 23;

pub(crate) const fn mfx(grupo: u32, a: u32, b: u32) -> u32 {
    cabecera(2, grupo, a, b)
}

/// Los pozos que se encienden.
pub(crate) const POZO_HCP: u32 = 1 << 8;
pub(crate) const POZO_MFX: u32 = 1 << 9;

/// Enciende el pozo de MFX (`mfx`) o el de HEVC desde gen 12.
pub(crate) fn despertar_pozo(l: &mut Lote, chip: &Chip, mfx: bool) {
    despertar_pozos(l, chip, if mfx { POZO_MFX } else { POZO_HCP });
}

/// Codificar con HCP o AVP usa los dos.
pub(crate) fn despertar_pozos(l: &mut Lote, chip: &Chip, cuales: u32) {
    if chip.graficos >= 1200 {
        // Los que se piden y las dos máscaras.
        l.orden(MI_FORCE_WAKEUP, 2)[1] = cuales | 1 << 24 | 1 << 25;
    }
}

/// Lo que lleva la palabra 1 de todo `VD_CONTROL_STATE` desde Meteor Lake: el
/// remedio 16021867713 apaga un ahorro de reloj del VDBOX.
pub(crate) fn sin_ahorro_de_reloj(chip: &Chip) -> u32 {
    u32::from(chip.graficos >= 1270) << 1
}

/// `MFX_PIPE_MODE_SELECT` para decodificar (VLD, formato largo).
pub(crate) fn modo(l: &mut Lote, norma: u32, antes_del_filtro: bool, despues_del_filtro: bool) {
    l.palabra(MFX_WAIT);
    let o = l.orden(mfx(0, 0, 0), 5);
    o[1] = norma | u32::from(antes_del_filtro) << 8 | u32::from(despues_del_filtro) << 9 | 1 << 17;
    l.palabra(MFX_WAIT);
}

/// `MFX_SURFACE_STATE` de un cuadro en mosaico Y: `formato` 4 es planar 4:2:0.
pub(crate) fn superficie(l: &mut Lote, f: &Forma, formato: u32, entrelazada: bool, croma_roja: u32) {
    let o = l.orden(mfx(0, 0, 1), 6);
    o[2] = (f.ancho - 1) << 4 | (f.alto - 1) << 18;
    o[3] = 1 << 0 | 1 << 1 | (f.paso() - 1) << 3 | u32::from(entrelazada) << 27 | formato << 28;
    o[4] = f.filas();
    o[5] = croma_roja;
}

/// Las direcciones que puede llevar `MFX_PIPE_BUF_ADDR_STATE`; cero es «no hay».
#[derive(Default)]
pub(crate) struct Direcciones {
    pub antes_del_filtro: u64,
    pub despues_del_filtro: u64,
    pub fila_intra: u64,
    pub fila_filtro: u64,
    pub referencias: [u64; 16],
}

pub(crate) fn buferes(l: &mut Lote, chip: &Chip, d: &Direcciones) {
    let largo = if chip.graficos >= 1100 { 68 } else { 65 };
    let o = l.orden(mfx(0, 0, 2), largo);
    direccion(o, 1, d.antes_del_filtro);
    direccion(o, 4, d.despues_del_filtro);
    direccion(o, 13, d.fila_intra);
    direccion(o, 16, d.fila_filtro);
    for (i, &r) in d.referencias.iter().enumerate() {
        direccion(o, 19 + 2 * i, r);
    }
}

/// `MFX_IND_OBJ_BASE_ADDR_STATE`: dónde está el flujo.
pub(crate) fn flujo(l: &mut Lote, va: u64) {
    let o = l.orden(mfx(0, 0, 3), 26);
    direccion(o, 1, va);
}

/// `MFX_BSP_BUF_BASE_ADDR_STATE`: los búferes de fila del analizador.
pub(crate) fn buferes_de_analisis(l: &mut Lote, bsd_mpc: u64, mpr: u64) {
    let o = l.orden(mfx(0, 0, 4), 10);
    direccion(o, 1, bsd_mpc);
    direccion(o, 4, mpr);
}

/// `MFX_QM_STATE`: 64 bytes de matriz (las que miden menos, rellenas con cero).
pub(crate) fn matriz(l: &mut Lote, tipo: u32, m: &[u8]) {
    let o = l.orden(mfx(0, 0, 7), 18);
    o[1] = tipo;
    for (p, b) in o[2..].iter_mut().zip(m.chunks(4)) {
        let mut v = [0u8; 4];
        v[..b.len()].copy_from_slice(b);
        *p = u32::from_le_bytes(v);
    }
}
