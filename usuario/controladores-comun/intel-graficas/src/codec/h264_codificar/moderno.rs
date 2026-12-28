//! Lo que cambia en H.264 desde DG2: `VDENC_CMD3` lleva los costes y
//! `VDENC_AVC_IMG_STATE`, la imagen. Los valores son los de la calidad media
//! (`TargetUsage` 4) de intel-media-driver (MIT), los mismos en DG2, Meteor
//! Lake, Lunar Lake, Battlemage y Panther Lake salvo donde se dice. Investigación:
//! I-131.

use super::{Cuadro, I, P};
use crate::codec::lote::Lote;
use crate::codec::vdenc::{self, vdenc};

const CMD3: u32 = vdenc(1, 0, 0x0a);
const AVC_IMG_STATE: u32 = vdenc(1, 0, 5);
const AVC_SLICE_STATE: u32 = vdenc(1, 0, 0x0c);

/// El redondeo del cuantizador, en octavos.
pub(super) const REDONDEO_INTRA: u32 = 5;
pub(super) const REDONDEO_P: u32 = 3;

/// `VDENC_CMD3`, palabra 16, por tipo de cuadro y cuantizador desde 10.
#[rustfmt::skip]
const COSTE_16: [[u8; 42]; 2] = [
    [
        0x1c, 0x1c, 0x1c, 0x20, 0x24, 0x2c, 0x30, 0x1a, 0x1e, 0x20, 0x24, 0x1a, 0x1e, 0x1e, 0x18, 0x1c, 0x18, 0x18, 0x14, 0x14, 0x16,
        0x14, 0x14, 0x14, 0x12, 0x12, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e,
    ],
    [
        0x0c, 0x0c, 0x0c, 0x0e, 0x10, 0x12, 0x14, 0x0a, 0x0c, 0x0e, 0x10, 0x0c, 0x0e, 0x0e, 0x0e, 0x0e, 0x0c, 0x0e, 0x0e, 0x0c, 0x0e,
        0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0e,
    ],
];

/// `VDENC_CMD3`, palabra 22, por cuantizador desde 10: las dos lambdas.
#[rustfmt::skip]
const LAMBDAS: [[u32; 42]; 2] = [
    [
        0x0002_0002, 0x0002_0002, 0x0002_0002, 0x0002_0003, 0x0003_0004, 0x0003_0005, 0x0004_0006, 0x0004_0008, 0x0005_000a, 0x0005_000d,
        0x0006_0010, 0x0007_0014, 0x0008_001a, 0x0009_0021, 0x000a_0029, 0x000b_0034, 0x000d_0042, 0x000e_0053, 0x0010_0068, 0x0012_0084,
        0x0014_00a6, 0x0017_00d1, 0x001a_0108, 0x001d_014c, 0x0021_01a3, 0x0025_0210, 0x0029_0299, 0x002e_0346, 0x0034_0420, 0x003a_0533,
        0x0042_068d, 0x004a_0841, 0x0053_0a66, 0x005d_0d1a, 0x0068_1082, 0x0075_14cc, 0x0084_1a34, 0x0094_2104, 0x00a6_2999, 0x00ba_3469,
        0x00d1_4209, 0x00eb_5333,
    ],
    [
        0x0003_0003, 0x0003_0003, 0x0003_0003, 0x0004_0004, 0x0004_0005, 0x0005_0006, 0x0005_0008, 0x0006_000a, 0x0007_000c, 0x0008_0010,
        0x0009_0014, 0x000a_0019, 0x000b_0020, 0x000c_0028, 0x000e_0033, 0x0010_0040, 0x0012_0051, 0x0014_0066, 0x0016_0081, 0x0019_00a2,
        0x001c_00cc, 0x0020_0102, 0x0024_0145, 0x0028_0199, 0x002d_0204, 0x0033_028a, 0x0039_0333, 0x0040_0408, 0x0048_0514, 0x0051_0666,
        0x005b_0810, 0x0066_0a28, 0x0073_0ccc, 0x0081_1020, 0x0091_1451, 0x00a2_1999, 0x00b6_2041, 0x00cd_28a3, 0x00e6_3333, 0x0102_4082,
        0x0122_5146, 0x0145_6666,
    ],
];

/// `VDENC_PIPE_MODE_SELECT`: H.264 en 4:2:0, con la precarga de cada versión.
pub(super) fn modo(l: &mut Lote, version: u32) {
    let o = l.orden(vdenc::PIPE_MODE_SELECT, vdenc::largo_de_modo(version));
    o[1] = 2 | 1 << 5 | 1 << 15 | 1 << 17 | 1 << 21 | 1 << 24;
    // Región de la estimación gruesa, borde izquierdo y cuánto se lee.
    o[2] = 1 | 1 << 3 | 15 << 8 | 5 << 16;
    if version >= 1270 {
        o[2] |= 2 << 4 | 2 << 20;
    }
    o[5] = 1 << 8 | 1 << 17;
}

/// `VDENC_CMD3`: los costes de los modos y de los vectores.
pub(super) fn costes(l: &mut Lote, c: &Cuadro) {
    // El control de tasa no sale de aquí: de 10 a 51.
    let q = c.qp.clamp(10, 51);
    let i = (q - 10) as usize;
    let o = l.orden(CMD3, 23);
    o[1] = 0x0501_0000;
    o[2] = match q {
        ..=41 => 0x1a1a_0a0a,
        42 => 0x1f1a_0a0a,
        43 => 0x2a1a_0a0a,
        _ => 0x2d1f_0a0a,
    };
    o[14] = 0x0c24_0400;
    o[16] = u32::from(COSTE_16[c.tipo][i]) << 16;
    o[22] = LAMBDAS[c.tipo][i];
    if c.tipo == I {
        o[13] = 4;
        o[17] = 0x0c0e_2406;
    } else {
        o[3..9].copy_from_slice(&[0x1c14_0c04, 0x3c34_2c24, 0x5c54_4c44, 0x1610_0a03, 0x302a_231d, 0x4a43_3d36]);
        o[12] = 0x101a_061d;
        o[13] = 0x0c04_0000;
        o[17] = 0x2010_3506;
    }
}

/// `VDENC_AVC_IMG_STATE`.
pub(super) fn imagen(l: &mut Lote, c: &Cuadro) {
    let (mbw, mbh) = c.mbs;
    let o = l.orden(AVC_IMG_STATE, if c.version < 1270 { 20 } else { 26 });
    // El tipo del cuadro y subpíxel a un cuarto.
    o[1] = 0x301 | (c.tipo as u32) << 2 | 3 << 6;
    o[2] = 0x0002_8240 | if c.version < 2000 { 0x7000_0000 } else { 0x4000_0000 };
    o[3] = (mbh - 1) | mbw << 16;
    o[7] = 0xffff_0000;
    // Lo que alcanzan los vectores en vertical, por nivel.
    o[8] = if c.nivel <= 30 { 0x0400_2000 } else { 0x0800_2000 };
    // El cuantizador, de 10 a 51.
    o[12] = 0x0f00_0000 | 51 << 8 | 10;
    o[14] = 0xff20_0000 | c.qp;
    // En la parte alta, umbrales; en el segundo byte, el orden de salida del
    // cuadro y el de su referencia (dos por cuadro).
    let orden = |numero: u32| (2 * numero & 0xff) << 8;
    o[15] = 0x0bb8_0002 | orden(c.numero);
    o[16] = 0x0e10_0004;
    o[17] = 0x1388_0006;
    o[18] = 0x1f40_000a;
    o[19] = 0x2328_0012;
    if c.version >= 1270 {
        o[22] = 0x3300_0000;
    }
    if c.version >= 2000 {
        o[25] = 0x0060_00c0;
    }
    if c.tipo == P {
        o[2] |= 7;
        // Una referencia, la 0; las otras dos, vacías.
        o[5] = 1 << 31 | 0xf << 16 | 0xf << 8;
        o[10] = 0x0320_0000;
        o[11] = 0x0960_0640;
        o[13] = 0x0640_0000;
        o[16] |= orden(c.numero.wrapping_sub(1));
    } else {
        o[10] = 0x03e8_0000;
        o[11] = 0x0bb8_07d0;
        o[13] = 0x07d0_0000;
    }
}

/// `VDENC_AVC_SLICE_STATE`: el mismo redondeo que lleva el PAK.
pub(super) fn porcion(l: &mut Lote, c: &Cuadro) {
    let o = l.orden(AVC_SLICE_STATE, 4);
    o[1] = REDONDEO_INTRA | 1 << 3 | if c.tipo == P { REDONDEO_P << 4 | 1 << 7 } else { 2 << 4 };
}
