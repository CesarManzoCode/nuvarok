//! Los arreglos que pide cada revisión del hardware: bits que hay que poner
//! para que no falle o no se cuelgue. Los números son los que Intel da a cada
//! uno. Las tablas se sacaron de los datos de I-125; se ponen al iniciar el GT,
//! al iniciar cada motor (el GuC los repite tras reiniciarlo) y dentro de cada
//! contexto de dibujo.

use alloc::vec::Vec;

use crate::chip::Familia::{self, AlderLakeN, AlderLakeP, Broxton, CoffeeLake, Dg1, IceLake, RaptorLakeP, RocketLake, Skylake, TigerLake};
use crate::chip::Chip;
use crate::gt::{Clase, Gt, Unidad, Version};

/// Las tres variantes de DG2.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dg2 {
    G10,
    G11,
    G12,
}

impl Dg2 {
    pub fn de(dispositivo: u16) -> Dg2 {
        match dispositivo {
            0x56a5 | 0x56a6 | 0x56b0 | 0x56b1 | 0x56ba..=0x56bd | 0x5693..=0x5695 | 0x56c1 => Dg2::G11,
            0x56a3 | 0x56a4 | 0x56b2 | 0x56b3 | 0x5696 | 0x5697 => Dg2::G12,
            _ => Dg2::G10,
        }
    }
}

/// De qué depende que toque un arreglo.
pub struct Caso {
    pub v: Version,
    pub medios: bool,
    f: Familia,
    pub dg2: Option<Dg2>,
    /// Guarda datos de compresión aparte.
    comprime: bool,
    nueve: bool,
    atom: bool,
    once: bool,
    doce: bool,
    /// El motor, en los que van por motor.
    instancia: u32,
}

impl Caso {
    pub fn nuevo(chip: &Chip, v: Version, medios: bool, dispositivo: u16) -> Caso {
        Caso {
            v,
            medios,
            f: chip.familia,
            dg2: (chip.familia == Familia::Dg2).then(|| Dg2::de(dispositivo)),
            comprime: chip.graficos >= 2000,
            nueve: chip.graficos < 1100,
            atom: chip.es_atom9(),
            once: (1100..1200).contains(&chip.graficos),
            doce: (1200..1255).contains(&chip.graficos),
            instancia: 0,
        }
    }

    fn de(&self, instancia: u32) -> Caso {
        Caso { instancia, ..*self }
    }
}

fn entre(v: Version, desde: u32, hasta: u32) -> bool {
    (desde..=hasta).contains(&v.numero)
}

struct Remedio {
    r: u32,
    quitar: u32,
    poner: u32,
    /// El registro está repetido en cada rodaja.
    repetido: bool,
    /// Los bits altos dicen cuáles cambian.
    mascara: bool,
    toca: fn(&Caso) -> bool,
}

const fn uno(r: u32, quitar: u32, poner: u32, toca: fn(&Caso) -> bool) -> Remedio {
    Remedio { r, quitar, poner, repetido: false, mascara: false, toca }
}

const fn uno_m(r: u32, quitar: u32, poner: u32, toca: fn(&Caso) -> bool) -> Remedio {
    Remedio { r, quitar, poner, repetido: false, mascara: true, toca }
}

const fn mcr(r: u32, quitar: u32, poner: u32, toca: fn(&Caso) -> bool) -> Remedio {
    Remedio { r, quitar, poner, repetido: true, mascara: false, toca }
}

const fn mcr_m(r: u32, quitar: u32, poner: u32, toca: fn(&Caso) -> bool) -> Remedio {
    Remedio { r, quitar, poner, repetido: true, mascara: true, toca }
}

/// Al iniciar cada GT.
const GT: &[Remedio] = &[
    uno(0x9434, 0x0002_0000, 0x0002_0000, |c| !c.medios && c.dg2 == Some(Dg2::G10)), // 22010523718
    mcr(0x9524, 0x1000_0000, 0x1000_0000, |c| !c.medios && c.dg2 == Some(Dg2::G10)), // 14011006942
    mcr(0xe90c, 0x6000_0000, 0x0000_0000, |c| !c.medios && entre(c.v, 1255, 1255)), // 14014830051
    mcr(0xcf2c, 0x0000_0008, 0x0000_0008, |c| !c.medios && entre(c.v, 1255, 1255)), // 18018781329
    mcr(0xcf30, 0x0000_0008, 0x0000_0008, |c| !c.medios && entre(c.v, 1255, 1255)), // 18018781329
    mcr(0xcf34, 0x0000_0008, 0x0000_0008, |c| !c.medios && entre(c.v, 1255, 1255)), // 18018781329
    mcr(0xcf38, 0x0000_0008, 0x0000_0008, |c| !c.medios && entre(c.v, 1255, 1255)), // 18018781329
    mcr(0xcf54, 0x0000_1004, 0x0000_1004, |c| !c.medios && entre(c.v, 1255, 1255)), // 1509235366
    uno(0x9424, 0x0000_0002, 0x0000_0000, |c| !c.medios && entre(c.v, 1270, 1271) && c.v.paso < 4), // 14015795083
    mcr(0xcf30, 0x0000_0008, 0x0000_0008, |c| !c.medios && entre(c.v, 1270, 1274)), // 14018575942
    mcr(0x8718, 0x0080_0000, 0x0080_0000, |c| !c.medios && entre(c.v, 1270, 1274)), // 22016670082
    uno(0x8718, 0x0080_0000, 0x0080_0000, |c| c.medios && entre(c.v, 1300, 1300)), // 22016670082
    mcr(0xb0c8, 0xffff_f000, 0x1111_1000, |c| !c.medios && entre(c.v, 2001, 2001)), // 16025250150
    mcr(0xe7cc, 0x0000_0100, 0x0000_0100, |c| !c.medios && entre(c.v, 2001, 2001)), // 16025250150
    uno(0x9454, 0x0000_0010, 0x0000_0010, |c| !c.medios && entre(c.v, 3000, 3000) && c.v.paso < 4), // 14021871409
    uno(0xc50c, 0x0000_0002, 0x0000_0002, |c| !c.medios && entre(c.v, 3000, 3005)), // 16028005424
    mcr(0xb188, 0x0000_0008, 0x0000_0008, |c| !c.medios && entre(c.v, 1255, 1255)),
    mcr(0x8724, 0x4000_0000, 0x4000_0000, |c| !c.medios && entre(c.v, 1255, 1255)),
    mcr(0xb158, 0x0000_03ff, 0x0000_007f, |c| !c.medios && entre(c.v, 2001, 9999)),
    mcr(0xb658, 0x0000_03ff, 0x0000_007f, |c| c.medios && entre(c.v, 2000, 9999)),
    mcr(0x8828, 0x0004_0000, 0x0000_0000, |c| !c.medios && entre(c.v, 2001, 9999) && c.comprime),
    mcr(0x8828, 0x0080_0000, 0x0080_0000, |c| !c.medios && entre(c.v, 2001, 9999) && c.comprime),
    uno(0x82a8, 0x0004_0000, 0x0000_0000, |c| c.medios && entre(c.v, 2000, 9999)),
    uno(0x82a8, 0x0080_0000, 0x0080_0000, |c| c.medios && entre(c.v, 2000, 9999)),
    mcr(0xb108, 0x1000_0000, 0x1000_0000, |c| !c.medios && entre(c.v, 2001, 9999)),
    mcr(0xb608, 0x1000_0000, 0x1000_0000, |c| c.medios && entre(c.v, 2000, 9999)),
    mcr(0xb104, 0x0010_0000, 0x0010_0000, |c| !c.medios && entre(c.v, 2001, 9999) && c.comprime),
    mcr(0xb604, 0x0010_0000, 0x0010_0000, |c| c.medios && entre(c.v, 2000, 9999) && c.comprime),
    mcr(0x4148, 0x0000_000f, 0x0000_0000, |c| !c.medios && entre(c.v, 2001, 9999)),
    mcr(0x4148, 0x0000_000f, 0x0000_0000, |c| c.medios && entre(c.v, 1301, 9999)),
    mcr(0xb154, 0x0002_0000, 0x0002_0000, |c| !c.medios && entre(c.v, 2004, 2004)),
    mcr(0xb654, 0x0002_0000, 0x0002_0000, |c| c.medios && entre(c.v, 2000, 2000)),
    uno(0x4090, 0x0000_0100, 0x0000_0100, |c| c.nueve && c.f < CoffeeLake),
    uno(0x4ddc, 0x8800_0000, 0x8800_0000, |c| c.nueve && !c.atom),
    uno(0x4090, 0x0200_0000, 0x0200_0000, |c| c.nueve),
    uno(0x940c, 0x0000_4000, 0x0000_4000, |c| c.nueve && !c.atom),
    uno(0x4ab0, 0x0004_0000, 0x0004_0000, |c| c.nueve && !c.atom && c.f != Skylake),
    uno(0x4b80, 0x0000_300f, 0x0000_1001, |c| c.once),
    uno(0xb43c, 0x0000_0280, 0x0000_0280, |c| c.once),
    uno(0x4080, 0x0000_0080, 0x0000_0080, |c| c.once),
    uno(0x4ab8, 0x8000_0000, 0x8000_0000, |c| c.once),
    uno(0x9434, 0x0000_0108, 0x0000_0108, |c| c.once),
    uno(0x94e4, 0x0000_0020, 0x0000_0020, |c| c.once),
    uno(0x9524, 0x0001_0000, 0x0001_0000, |c| c.once),
    uno(0x94d4, 0x0003_0000, 0x0003_0000, |c| c.f == IceLake),
    uno(0x9550, 0x0000_0200, 0x0000_0000, |c| c.once),
    uno(0x9550, 0x0000_0200, 0x0000_0200, |c| c.doce),
    uno(0x9424, 0x0000_0002, 0x0000_0000, |c| c.doce),
    uno(0x9528, 0x0000_0200, 0x0000_0200, |c| c.f == Dg1),
    uno(0x94e4, 0x0008_0000, 0x0008_0000, |c| c.f == Dg1),
];

/// En cada motor de video, desde su base.
const VIDEO: &[Remedio] = &[
    uno(0x3f10, 0x0040_0000, 0x0040_0000, |c| entre(c.v, 1200, 1255) && c.instancia % 2 == 0), // 14011060649
    uno(0x3f1c, 0x0000_0008, 0x0000_0008, |c| c.medios && entre(c.v, 1300, 1300)), // 16021867713
    uno(0x3f10, 0x0040_0000, 0x0040_0000, |c| c.medios && entre(c.v, 2000, 2000)), // 14017421178
    uno(0x3f1c, 0x0000_0008, 0x0000_0008, |c| c.medios && entre(c.v, 2000, 2000)), // 16021867713
    uno(0x3f08, 0x0000_0020, 0x0000_0020, |c| c.medios && entre(c.v, 2000, 2000)), // 14019449301
    uno(0x3f1c, 0x0000_0008, 0x0000_0008, |c| c.medios && entre(c.v, 1301, 1301)), // 16021867713
    uno(0x3f08, 0x0000_0020, 0x0000_0020, |c| c.medios && entre(c.v, 1301, 1301)), // 14019449301
    uno(0x3f1c, 0x0000_0008, 0x0000_0008, |c| c.medios && entre(c.v, 3000, 3000)), // 16021867713
    uno(0x3f10, 0x0040_0000, 0x0040_0000, |c| c.medios && entre(c.v, 3000, 3000)), // 16021865536
    uno(0x3f10, 0x0040_0000, 0x0040_0000, |c| c.medios && entre(c.v, 3002, 3002)), // 16021865536
    uno(0x3f1c, 0x0000_0008, 0x0000_0008, |c| c.medios && entre(c.v, 3002, 3002)), // 16021867713
    uno(0x3f10, 0x0000_0200, 0x0000_0200, |c| c.medios && entre(c.v, 3000, 3000) && c.v.paso < 4), // 14021486841
];

/// En el motor de dibujo o, si el chip no lo tiene, en el primero de cómputo.
const CALCULO: &[Remedio] = &[
    mcr(0xe7cc, 0x0000_0010, 0x0000_0010, |c| entre(c.v, 1255, 1255)), // 22013037850
    mcr(0xe7c8, 0x4000_0000, 0x4000_0000, |c| entre(c.v, 1255, 1255)), // 22014226127
    uno_m(0x83b4, 0x0000_0010, 0x0000_0010, |c| entre(c.v, 1255, 1255)), // 18017747507
    mcr(0xe7cc, 0x0000_00e0, 0x0000_0040, |c| c.dg2 == Some(Dg2::G11)), // 22012826095, 22013059131
    mcr(0xe7c8, 0x0000_8000, 0x0000_8000, |c| c.dg2 == Some(Dg2::G11)), // 22013059131
    mcr_m(0xe48c, 0x0000_0800, 0x0000_0800, |c| entre(c.v, 1255, 1255)), // 14015227452
    mcr(0xe7cc, 0x0400_0000, 0x0400_0000, |c| entre(c.v, 1255, 1255)), // 18028616096
    mcr(0xe7cc, 0x0080_0000, 0x0080_0000, |c| entre(c.v, 1255, 1255)), // 22015475538
    mcr_m(0xe420, 0x0000_0008, 0x0000_0008, |c| c.dg2 == Some(Dg2::G11)), // 22012654132
    mcr_m(0xe5f0, 0x0000_0008, 0x0000_0008, |c| entre(c.v, 1255, 1255)), // 14015150844
    mcr_m(0xe49c, 0x0000_0200, 0x0000_0200, |c| entre(c.v, 1270, 1274)), // 14017856879
    mcr_m(0xe5f0, 0x0000_0008, 0x0000_0008, |c| entre(c.v, 1270, 1271)), // 14015150844
    mcr_m(0xe4f4, 0x0000_0002, 0x0000_0002, |c| entre(c.v, 1270, 1274)), // 14020495402
    mcr(0xe7c8, 0x0000_2000, 0x0000_2000, |c| entre(c.v, 2004, 2004)), // 18032247524
    mcr(0xe7cc, 0x0000_8000, 0x0000_8000, |c| entre(c.v, 2004, 2004)), // 16018712365
    mcr_m(0xe49c, 0x0000_4000, 0x0000_4000, |c| entre(c.v, 2004, 2004)), // 14020338487
    mcr_m(0xe48c, 0x0000_0200, 0x0000_0200, |c| entre(c.v, 2001, 2004)), // 18034896535, 16021540221
    mcr(0xe7cc, 0x0000_1000, 0x0000_1000, |c| entre(c.v, 2004, 2004)), // 14018471104
    mcr_m(0xe4c4, 0x0000_0800, 0x0000_0800, |c| entre(c.v, 2004, 2004)), // 16018610683
    mcr_m(0xe4c4, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 2004, 2004)), // 13012615864
    mcr(0xe7cc, 0x0000_8000, 0x0000_8000, |c| entre(c.v, 2001, 2002)), // 16018712365
    mcr_m(0xe4f0, 0x0000_0002, 0x0000_0002, |c| entre(c.v, 2001, 9999)), // 16018737384
    mcr_m(0xe49c, 0x0000_4000, 0x0000_4000, |c| entre(c.v, 2001, 2002)), // 14020338487
    mcr(0xe7c8, 0x0000_2000, 0x0000_2000, |c| entre(c.v, 2001, 2002)), // 18032247524
    mcr(0xe7cc, 0x0000_1000, 0x0000_1000, |c| entre(c.v, 2001, 2002)), // 14018471104
    mcr(0xe7c8, 0x0400_0000, 0x0400_0000, |c| entre(c.v, 2001, 2001)), // 14019811474
    mcr_m(0xe4c4, 0x0000_1000, 0x0000_1000, |c| entre(c.v, 2001, 2002)), // 14021821874, 14022954250
    mcr_m(0xe4c4, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 2001, 2002)), // 13012615864
    mcr_m(0xe194, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 3000, 3001)), // 14021402888
    mcr_m(0xe48c, 0x0000_0200, 0x0000_0200, |c| entre(c.v, 3000, 3000) && c.v.paso < 4), // 18034896535
    mcr_m(0xe18c, 0x0000_0c00, 0x0000_0400, |c| entre(c.v, 3000, 3000) && c.v.paso < 4), // 16024792527
    mcr_m(0xe5f4, 0x0000_1000, 0x0000_1000, |c| entre(c.v, 3000, 3001) || entre(c.v, 3003, 3005)), // 14023061436
    mcr_m(0xe4c4, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 3000, 3001) || entre(c.v, 3003, 3005)), // 13012615864
    mcr_m(0xe194, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 3003, 3005)), // 14021402888
    mcr(0xe530, 0x0000_0400, 0x0000_0400, |c| entre(c.v, 2000, 9999)),
];

/// En el motor de dibujo.
const DIBUJO: &[Remedio] = &[
    uno_m(0x20ec, 0x0000_0002, 0x0000_0002, |c| entre(c.v, 1200, 1255)), // 14010826681, 1606700617, 22010271021, 18019627453
    mcr_m(0xe18c, 0x0000_0200, 0x0000_0200, |c| entre(c.v, 1255, 1255)), // 1509727124
    mcr_m(0xe4f4, 0x0000_8000, 0x0000_8000, |c| entre(c.v, 1255, 1255)), // 22012856258
    mcr_m(0xe5f0, 0x0000_3800, 0x0000_0000, |c| entre(c.v, 1255, 1255)), // 22010960976, 14013347512
    mcr_m(0xe194, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 2004, 2004)), // 14021402888
    mcr_m(0xe194, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 2001, 2002)), // 14021402888
    mcr_m(0xe18c, 0x0000_0001, 0x0000_0001, |c| entre(c.v, 1200, 1274)),
    mcr(0xb158, 0x0000_03ff, 0x0000_007f, |c| entre(c.v, 1255, 1255)),
    mcr(0xb158, 0x0000_03ff, 0x0000_007f, |c| entre(c.v, 1270, 1274)),
    uno_m(0x20e0, 0x0000_4000, 0x0000_4000, |c| c.nueve || c.once || c.doce),
    uno(0xb004, 0x0000_0080, 0x0000_0080, |c| c.nueve && !c.atom),
    uno_m(0x20d4, 0x0000_0004, 0x0000_0004, |c| c.nueve),
    uno(0xb11c, 0x0000_0004, 0x0000_0004, |c| c.nueve),
    uno(0xb118, 0x0020_0000, 0x0020_0000, |c| c.nueve),
    uno(0xb008, 0x0000_0001, 0x0000_0000, |c| c.nueve),
    uno(0xb118, 0x0040_0000, 0x0000_0000, |c| c.nueve),
    uno(0xb11c, 0x0000_0100, 0x0000_0000, |c| c.nueve),
    uno_m(0x20e4, 0x0000_0400, 0x0000_0400, |c| c.f == Broxton),
    uno(0xb100, 0x00ff_c000, 0x00f8_4000, |c| c.atom),
    uno_m(0x2090, 0x0000_0020, 0x0000_0020, |c| c.once),
    uno(0xb004, 0x0fc0_0000, 0x0fc0_0000, |c| c.once),
    uno(0xb004, 0x0000_007f, 0x0000_0001, |c| c.once),
    uno(0xb404, 0x0000_0fe0, 0x0000_0020, |c| c.once),
    uno(0xb118, 0x0000_0040, 0x0000_0040, |c| c.once),
    uno(0xb000, 0x4000_0000, 0x4000_0000, |c| c.once),
    uno(0xb140, 0x0008_0000, 0x0000_0000, |c| c.once),
    uno_m(0x20d4, 0x0000_0080, 0x0000_0080, |c| c.once),
    uno(0x20a0, 0x0008_0000, 0x0008_0000, |c| c.once || c.doce),
    uno_m(0x20ec, 0x0000_0002, 0x0000_0002, |c| c.once || c.doce),
    uno_m(0xe4f4, 0x0000_4000, 0x0000_4000, |c| c.doce),
    uno_m(0xe18c, 0x0000_8000, 0x0000_8000, |c| c.doce),
    uno_m(0xe4f4, 0x0000_0100, 0x0000_0100, |c| c.doce && c.f != Dg1),
    uno_m(0xe48c, 0x0000_0200, 0x0000_0200, |c| c.doce && c.f != Dg1),
    uno_m(0x2050, 0x0000_1080, 0x0000_1080, |c| matches!(c.f, TigerLake | RocketLake | AlderLakeP | AlderLakeN | RaptorLakeP)),
];

/// En todos los motores, desde su base.
const TODOS: &[Remedio] = &[
    uno_m(0xd4, 0x0000_c000, 0x0000_c000, |c| !c.medios && entre(c.v, 2004, 2004)), // 18032095049, 16021639441
    uno_m(0xd4, 0x0000_c000, 0x0000_c000, |c| !c.medios && entre(c.v, 2001, 2002)), // 16021639441
    uno_m(0xd4, 0x0000_c000, 0x0000_c000, |c| c.medios && entre(c.v, 2000, 2000)), // 16021639441
    uno_m(0xd4, 0x0000_c000, 0x0000_c000, |c| c.medios && entre(c.v, 1301, 1301)), // 16021639441
    uno_m(0x50, 0x0000_1000, 0x0000_1000, |c| c.medios && entre(c.v, 1301, 3000)), // 16023105232
    uno_m(0x50, 0x0000_1000, 0x0000_1000, |c| !c.medios && entre(c.v, 2001, 3001)), // 16023105232
];

/// En cada contexto de dibujo, con sus propias órdenes: se guardan con él.
const CONTEXTO: &[Remedio] = &[
    mcr_m(0x731c, 0x0000_4000, 0x0000_4000, |c| entre(c.v, 1255, 1255)), // 16013271637
    uno_m(0x83a4, 0x0000_ffff, 0x0000_4000, |c| entre(c.v, 1255, 1255)), // 14014947963
    mcr_m(0x703c, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 1255, 1255)), // 18018764978
    uno_m(0x7004, 0x0000_0800, 0x0000_0800, |c| entre(c.v, 1255, 1255)), // 18019271663
    mcr_m(0x7044, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 1255, 1255)), // 14019877138
    uno_m(0x7004, 0x0000_0800, 0x0000_0800, |c| entre(c.v, 1270, 1274)), // 18019271663
    mcr_m(0x7044, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 1270, 1274)), // 14019877138
    uno_m(0x83a8, 0x0000_2000, 0x0000_2000, |c| entre(c.v, 2004, 2004)), // 14019386621
    mcr_m(0x7044, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 2004, 2004)), // 14019877138
    mcr_m(0x7044, 0x0000_0400, 0x0000_0400, |c| entre(c.v, 2004, 2004)), // 14019988906
    uno_m(0x7010, 0x0000_4000, 0x0000_4000, |c| entre(c.v, 2004, 2004)), // 18033852989
    mcr_m(0x6208, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 2001, 9999)), // 14021567978
    mcr_m(0x5588, 0x0000_0400, 0x0000_0400, |c| entre(c.v, 2004, 2004)), // 14020756599
    mcr_m(0x62a8, 0x0000_0240, 0x0000_0240, |c| entre(c.v, 2004, 2004)), // 14021490052
    mcr_m(0x6204, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 2004, 2004)), // 15016589081
    mcr_m(0x6204, 0x0000_0100, 0x0000_0100, |c| entre(c.v, 2001, 2001)), // 15010599737
    uno_m(0x83a8, 0x0000_2000, 0x0000_2000, |c| entre(c.v, 2001, 2002)), // 14019386621
    mcr_m(0x5588, 0x0000_0400, 0x0000_0400, |c| entre(c.v, 2001, 2001)), // 14020756599
    mcr_m(0x7044, 0x0000_0400, 0x0000_0400, |c| entre(c.v, 2001, 2002)), // 14019988906
    mcr_m(0x7044, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 2001, 2002)), // 14019877138
    mcr_m(0x62a8, 0x0000_0240, 0x0000_0240, |c| entre(c.v, 2001, 2001)), // 14021490052
    mcr_m(0x6204, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 2001, 2002)), // 15016589081
    uno_m(0x7300, 0x0000_1000, 0x0000_1000, |c| entre(c.v, 2001, 2002)), // 22021007897
    uno_m(0x7010, 0x0000_4000, 0x0000_4000, |c| entre(c.v, 2001, 2001)), // 18033852989
    mcr_m(0x62a8, 0x0000_0240, 0x0000_0240, |c| entre(c.v, 3000, 3000) && c.v.paso < 4), // 14021490052
    uno_m(0x7300, 0x0000_1000, 0x0000_1000, |c| entre(c.v, 3000, 3005)), // 22021007897
    mcr_m(0x731c, 0x0000_2000, 0x0000_2000, |c| entre(c.v, 3000, 3005)), // 14024681466
    mcr_m(0x6204, 0x0000_0040, 0x0000_0040, |c| entre(c.v, 3000, 3000) && c.v.paso < 4), // 15016589081
    mcr_m(0x6208, 0x0000_0020, 0x0000_0020, |c| entre(c.v, 1255, 1255)),
    uno_m(0x7014, 0x0000_2000, 0x0000_2000, |c| c.nueve && !c.atom),
    uno_m(0xe194, 0x0000_0100, 0x0000_0100, |c| c.nueve && !c.atom),
    uno_m(0xe4f0, 0x0000_8100, 0x0000_8100, |c| c.nueve),
    uno_m(0xe194, 0x0000_0014, 0x0000_0014, |c| c.nueve),
    uno_m(0x7004, 0x0000_0042, 0x0000_0042, |c| c.nueve),
    uno_m(0xe188, 0x0000_0008, 0x0000_0000, |c| c.nueve),
    uno_m(0x7300, 0x0000_8020, 0x0000_8020, |c| c.nueve),
    uno_m(0x7300, 0x0000_0010, 0x0000_0010, |c| c.nueve),
    uno_m(0xe184, 0x0000_0002, 0x0000_0002, |c| c.nueve && !c.atom),
    uno_m(0xe180, 0x0000_2000, 0x0000_2000, |c| c.nueve),
    uno_m(0x2580, 0x0000_0001, 0x0000_0000, |c| c.nueve),
    uno_m(0x2580, 0x0000_0006, 0x0000_0004, |c| c.nueve),
    uno_m(0x5588, 0x0000_0200, 0x0000_0200, |c| c.atom),
    uno_m(0xe4f0, 0x0000_0020, 0x0000_0020, |c| c.f == Broxton),
    uno_m(0x7014, 0x0000_0100, 0x0000_0100, |c| c.atom || c.nueve && c.f >= CoffeeLake),
    uno_m(0xe100, 0x0000_0010, 0x0000_0010, |c| c.nueve && !c.atom && c.f != Skylake),
    uno(0x7034, 0xffff_ffff, 0x0000_0200, |c| c.once),
    uno_m(0xe5f4, 0x0000_0010, 0x0000_0010, |c| c.once),
    uno_m(0xe420, 0x0000_0010, 0x0000_0010, |c| c.once),
    uno_m(0x2580, 0x0000_0006, 0x0000_0002, |c| c.once || c.doce),
    uno_m(0xe18c, 0x0000_0020, 0x0000_0020, |c| c.once),
    uno_m(0xe48c, 0x0000_0080, 0x0000_0080, |c| c.once),
    uno_m(0x7000, 0x0000_8000, 0x0000_8000, |c| c.once && c.f != IceLake),
    uno_m(0x7304, 0x0000_0200, 0x0000_0200, |c| c.doce),
    uno(0x6604, 0xffff_ffff, 0xe004_0000, |c| c.doce),
    uno_m(0x7018, 0x0000_2000, 0x0000_2000, |c| c.doce && c.f != Dg1),
    uno_m(0x7300, 0x0000_0040, 0x0000_0040, |c| c.doce && c.f != Dg1),
    uno(0x5584, 0x0000_0020, 0x0000_0020, |c| c.doce),
    uno_m(0x7304, 0x0000_1000, 0x0000_0000, |c| c.f == Dg1),
    uno_m(0x7018, 0x0000_4000, 0x0000_4000, |c| c.f == Dg1),
];

/// Un registro que el GuC tiene que volver a poner tras reiniciar un motor.
#[derive(Clone, Copy)]
pub struct Guardado {
    pub r: u32,
    pub mascara: bool,
    pub repetido: bool,
}

fn poner(gt: &Gt, w: &Remedio, base: u32) {
    let r = w.r + base;
    let v = if w.mascara {
        w.quitar << 16 | w.poner
    } else {
        let antes = if w.repetido { gt.leer_mcr(r) } else { gt.leer(r) };
        antes & !w.quitar | w.poner
    };
    if w.repetido { gt.escribir_mcr(r, v) } else { gt.escribir(r, v) }
}

/// Los del GT. Hay que estar despierto, y antes de arrancar ningún motor.
pub fn al_gt(gt: &Gt, c: &Caso) {
    for w in GT.iter().filter(|w| (w.toca)(c)) {
        poner(gt, w, 0);
    }
    // 16023588340: Battlemage no puede guardar en la L2 lo que ve el
    // procesador, ni cortar su reloj.
    if !c.medios && c.v.numero == 2001 {
        gt.cambiar_mcr(0x4194, 0, 1 << 0);
        gt.escribir_mcr(0xb194 + 3 * 8, 0xf);
    }
}

/// Las listas que le tocan a un motor y desde qué base va cada una.
fn del_motor(u: &Unidad, primero: bool) -> impl Iterator<Item = (u32, &'static Remedio)> {
    let vacia: &'static [Remedio] = &[];
    let base = u.base;
    let video = if u.clase == Clase::Video { VIDEO } else { vacia };
    let calculo = if primero { CALCULO } else { vacia };
    let dibujo = if u.clase == Clase::Dibujo { DIBUJO } else { vacia };
    let suyos = video.iter().chain(TODOS).map(move |w| (base, w));
    suyos.chain(calculo.iter().chain(dibujo).map(|w| (0, w)))
}

/// Los de un motor. `primero`: es el de dibujo, o el primero de cómputo de un
/// chip sin él. Devuelve los registros que hay que reponer si se reinicia.
pub fn al_motor(gt: &Gt, c: &Caso, u: &Unidad, primero: bool) -> Vec<Guardado> {
    let c = c.de(u.instancia);
    let mut guardados = Vec::new();
    for (base, w) in del_motor(u, primero).filter(|(_, w)| (w.toca)(&c)) {
        poner(gt, w, base);
        guardados.push(Guardado { r: w.r + base, mascara: w.mascara, repetido: w.repetido && gt.hay_copias() });
    }
    guardados
}

/// Los de un contexto de dibujo: registro y valor, para que los ponga él.
pub fn al_contexto(gt: &Gt, c: &Caso) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = Vec::new();
    for w in CONTEXTO.iter().filter(|w| (w.toca)(c)) {
        let valor = if w.mascara {
            w.quitar << 16 | w.poner
        } else if w.quitar == u32::MAX {
            w.poner
        } else {
            gt.leer_mcr(w.r) & !w.quitar | w.poner
        };
        v.push((w.r, valor));
    }
    v
}
