//! Las órdenes de VDEnc que comparten H.264, HEVC, VP9 y AV1 desde DG2, con
//! los largos de cada generación. De intel-media-driver (MIT).

use super::lote::Lote;

/// La primera versión con las órdenes de aquí.
pub(crate) const DG2: u32 = 1250;

/// La cabecera de una orden de VDEnc: su código ocupa un bit más que en MFX.
pub(crate) const fn vdenc(codigo: u32, a: u32, b: u32) -> u32 {
    3 << 29 | 2 << 27 | codigo << 23 | a << 21 | b << 16
}

pub(crate) const PIPE_MODE_SELECT: u32 = vdenc(1, 0, 0);
pub(crate) const PIPE_BUF_ADDR_STATE: u32 = vdenc(1, 0, 4);
const WALKER_STATE: u32 = vdenc(1, 0, 7);
const WEIGHTSOFFSETS_STATE: u32 = vdenc(1, 0, 8);
pub(crate) const CONTROL_STATE: u32 = vdenc(1, 0, 0xb);
const VD_PIPELINE_FLUSH: u32 = vdenc(15, 0, 0);

/// `VD_PIPELINE_FLUSH` tras MFX: MFX y VDEnc hechos, VDEnc vaciado y el
/// intérprete de órdenes libre.
pub(crate) const MFX_HECHO: u32 = 1 << 17 | 1 << 4 | 1 << 3 | 1 << 1;

/// Las palabras de `VDENC_PIPE_BUF_ADDR_STATE`: crece por el final.
pub(crate) const fn largo_de_direcciones(version: u32) -> usize {
    match version {
        ..1100 => 37,
        ..1200 => 62,
        ..DG2 => 71,
        ..3000 => 89,
        _ => 99,
    }
}

/// `VDENC_PIPE_MODE_SELECT` tiene una palabra más desde Battlemage; Lunar Lake,
/// que es 20.04, no.
pub(crate) const fn largo_de_modo(version: u32) -> usize {
    if version < 2000 || version == 2004 { 6 } else { 7 }
}

/// Sin pesos: cada referencia vale uno.
pub(crate) fn pesos_neutros(l: &mut Lote) {
    let o = l.orden(WEIGHTSOFFSETS_STATE, 7);
    o[1] = 1 << 16 | 1;
    o[2] = 1 << 16 | 1;
}

/// `VDENC_WALKER_STATE` (DG2 y posteriores), en bloques: dónde empieza la
/// porción o el mosaico y dónde el siguiente.
pub(crate) fn recorrer(l: &mut Lote, desde: (u32, u32), hasta: (u32, u32)) {
    let o = l.orden(WALKER_STATE, 3);
    o[1] = desde.1 | desde.0 << 16 | 1 << 28;
    o[2] = hasta.1 | hasta.0 << 16;
}

pub(crate) fn vaciar(l: &mut Lote, que: u32) {
    l.orden(VD_PIPELINE_FLUSH, 2)[1] = que;
}
