//! Los aparatos que no dicen lo que hacen como lo declara su descriptor. Los
//! aplica el módulo que los toma (`ctl-entrada-precision` por USB).
//!
//! En estas pantallas táctiles, lo que marca que un contacto está tocando no es
//! el interruptor de punta sino otro bit. Los identificadores y qué bit vale en
//! cada uno son datos de hardware ya conocidos (fuente en la hoja I-082).

/// Con qué bit se sabe que un contacto está.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Validez {
    /// El interruptor de punta, como manda la especificación.
    #[default]
    Punta,
    /// El de «al alcance».
    Alcance,
    /// El de «confianza»; entonces no sirve para saber si es una palma.
    Confianza,
}

#[derive(Clone, Copy, Debug)]
pub struct Rareza {
    pub fabricante: u16,
    pub producto: u16,
    pub validez: Validez,
}

use crate::descriptor::Descriptor;

const fn r(fabricante: u16, producto: u16, validez: Validez) -> Rareza {
    Rareza { fabricante, producto, validez }
}

use Validez::{Alcance, Confianza};

pub const TABLA: [Rareza; 26] = [
    r(0x0596, 0x0500, Confianza), // 3M
    r(0x0596, 0x0502, Confianza),
    r(0x0596, 0x0506, Confianza),
    r(0x2087, 0x0a01, Alcance), // Cando
    r(0x2087, 0x0f01, Alcance),
    r(0x2087, 0x0703, Alcance),
    r(0x0eef, 0x480d, Alcance), // eGalax
    r(0x0eef, 0x480e, Alcance),
    r(0x0eef, 0x720c, Alcance),
    r(0x0eef, 0x726b, Alcance),
    r(0x0eef, 0x72a1, Alcance),
    r(0x0eef, 0x72c4, Alcance),
    r(0x0eef, 0x72d0, Alcance),
    r(0x0eef, 0x72fa, Alcance),
    r(0x0eef, 0x7302, Alcance),
    r(0x0dfc, 0x0003, Alcance), // General Touch
    r(0x0dfc, 0x0101, Alcance),
    r(0x22ed, 0x1010, Alcance), // Hanvon
    r(0x0486, 0x0185, Confianza), // ASUS
    r(0x0486, 0x0186, Confianza),
    r(0x062a, 0x7100, Confianza), // Turbo-X (MosArt)
    r(0x093a, 0x8001, Alcance), // PixArt
    r(0x093a, 0x8002, Alcance),
    r(0x093a, 0x8003, Alcance),
    r(0x0408, 0x3001, Confianza), // Quanta
    r(0x0483, 0x3261, Confianza), // Stantum
];

pub fn validez(fabricante: u16, producto: u16) -> Validez {
    TABLA.iter().find(|r| r.fabricante == fabricante && r.producto == producto).map_or(Validez::Punta, |r| r.validez)
}

/// Fabricante: Wacom.
pub const WACOM: u16 = 0x056a;
/// El dato de característica que pone a una Wacom a mandar sus informes propios.
pub const MODO_WACOM: u32 = 0xff0d_1002;

/// Las Wacom describen sus lápices en páginas propias (0xFF0D y 0xFF00) que
/// repiten las normales: el byte alto del uso dice cuál.
pub fn uso_wacom(uso: u32) -> u32 {
    let pagina = uso >> 16;
    if pagina != 0xff0d && pagina != 0xff00 {
        return uso;
    }
    let (sub, bajo) = (uso >> 8 & 0xff, uso & 0xff);
    if pagina == 0xff0d {
        // El aro es un dial.
        if uso & 0xffff == 0x0138 {
            return 0x0001_0037;
        }
        // Las teclas rápidas pasan a la página de botones.
        if (0x0910..=0x0933).contains(&(uso & 0xffff)) {
            return 0x0009_0000 | ((uso & 0xffff) - 0x0910 + 1);
        }
        let propio = matches!(uso & 0xffff, 0x36 | 0x5c | 0x5d | 0x77 | 0x132 | 0x136 | 0x137 | 0x139 | 0x1d0 | 0x220);
        if propio || matches!(sub, 0x04 | 0x09 | 0x0d | 0x10) {
            return uso;
        }
    } else if uso & 0xffff == 0x1d0 {
        return uso;
    }
    let pagina = if sub == 0 { 0x0d } else { sub };
    pagina << 16 | bajo
}

/// Arregla lo que un aparato describe a su manera.
pub fn corregir(fabricante: u16, descriptor: &mut Descriptor) {
    if fabricante != WACOM {
        return;
    }
    for c in &mut descriptor.colecciones {
        c.uso = uso_wacom(c.uso);
    }
    for c in &mut descriptor.campos {
        for (desde, hasta) in &mut c.usos {
            (*desde, *hasta) = (uso_wacom(*desde), uso_wacom(*hasta));
        }
    }
}
