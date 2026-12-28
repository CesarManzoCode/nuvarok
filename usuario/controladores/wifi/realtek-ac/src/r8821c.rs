//! La banda base y la radio del RTL8821C (una cadena, 2,4 y 5 GHz).

use controlador::espera::{self, pausa_us};
use controlador::fallo::{Causa, Fallo};

use crate::canal::{self, SUB_ARRIBA, Sintonia};
use crate::equipo::Equipo;
use crate::ordenes;
use crate::phy::{self, RF_TODO, Radio, aplicar, campo, escribir_rf, leer_rf};

/// Adónde apunta el conmutador de radio.
#[derive(Clone, Copy)]
enum Salida {
    /// 2,4 GHz por la antena compartida con Bluetooth.
    Btg,
    Wlg,
    Wla,
}

fn conmutar(e: &mut Equipo, salida: Salida) {
    e.regs.poner32(0x1080, 1 << 16);
    e.regs.poner32(0x0000, 1 << 26);
    let mut v = e.regs.l32(0x0cb8);
    match salida {
        Salida::Btg => {
            v = (v | 0x1_0000) & !0x00f4_0000;
            campo(e, 0x0a84, 0x00ff_0000, 0x0e);
            campo(e, 0x0a80, 0xffff, 0xfc84);
        }
        Salida::Wlg => {
            v = (v | 0x0070_0000) & !0x0085_0000;
            campo(e, 0x0a84, 0x00ff_0000, 0x12);
            campo(e, 0x0a80, 0xffff, 0x7532);
        }
        Salida::Wla => v = (v | 0x00d0_0000) & !0x0025_0000,
    }
    e.regs.e32(0x0cb8, v);
}

pub fn preparar(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    // Reiniciar la banda base encendiéndola, apagándola y volviéndola a encender.
    let v = e.regs.l8(0x0002) | 0x40;
    for paso in [v, v | 0x03, v & !0x03, (v & !0x03) | 0x03] {
        e.regs.e8(0x0002, paso);
    }
    e.regs.e8(0x001f, 0x07);
    pausa_us(10);
    e.regs.e8(0x00ef, 0x07);
    pausa_us(10);
    e.regs.quitar32(0x0808, 0x3000_0000);
    phy::tablas(e, r)?;
    let cristal = u32::from(r.efuse.cristal & 0x3f);
    campo(e, 0x0024, 0x7e00_0000, cristal);
    campo(e, 0x0028, 0x0000_007e, cristal);
    campo(e, 0x0a2c, 0x0044_0000, 0);
    e.regs.poner32(0x0808, 0x3000_0000);
    r.filtro_cck = [e.regs.l32(0x0a24), e.regs.l32(0x0a28), e.regs.l32(0x0aac)];
    e.regs.comprobar("preparar la banda base")
}

/// El filtro de transmisión CCK que exige China.
fn filtro_chino(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let c = s.central;
    let (a20, a24, a28, aac, rf) = if c == 14 {
        (0xe82c, 0x0000_b81c, 0, 0x0000_3667, [0u32; 4])
    } else if c == 13 || (c == 11 && s.ancho == 1) {
        (0xf8fe, 0x64b8_0c1c, 0x8810, 0x0123_5667, [0x27, 0x27, 0x29, 0x26])
    } else {
        (0xe82c, r.filtro_cck[0], r.filtro_cck[1] & 0xffff, r.filtro_cck[2], [0; 4])
    };
    campo(e, 0x0a20, 0xffff_0000, a20);
    e.regs.e32(0x0a24, a24);
    campo(e, 0x0a28, 0xffff, a28);
    e.regs.e32(0x0aac, aac);
    escribir_rf(e, 0, 0xee, RF_TODO, 2);
    for (entrada, valor) in [0x1e, 0x1c, 0x0e, 0x0c].into_iter().zip(rf) {
        escribir_rf(e, 0, 0x33, RF_TODO, entrada);
        escribir_rf(e, 0, 0x3f, RF_TODO, valor);
    }
    escribir_rf(e, 0, 0xee, RF_TODO, 0);
}

fn banda_base(e: &mut Equipo, r: &Radio, s: &Sintonia, norma_china: bool) {
    let c = s.central;
    if !s.g5 {
        aplicar(
            e,
            &[
                (0x0808, 1 << 28, 1),
                (0x0454, 0x80, 0),
                (0x0a80, 1 << 18, 0),
                (0x0814, 0xfc00, 15),
                (0x0c1c, 0x0f00, 0),
                (0x0860, 0x1ffe_0000, 0x96a),
            ],
        );
        if norma_china {
            filtro_chino(e, r, s);
        } else if c == 14 {
            e.regs.e32(0x0a24, 0x0000_b81c);
            campo(e, 0x0a28, 0xffff, 0);
            e.regs.e32(0x0aac, 0x0000_3667);
        } else {
            e.regs.e32(0x0a24, r.filtro_cck[0]);
            campo(e, 0x0a28, 0xffff, r.filtro_cck[1] & 0xffff);
            e.regs.e32(0x0aac, r.filtro_cck[2]);
        }
    } else {
        aplicar(e, &[(0x0a80, 1 << 18, 1), (0x0454, 0x80, 1), (0x0808, 1 << 28, 0), (0x0814, 0xfc00, 15)]);
        let grupo = match c {
            0..=64 => 1,
            65..=144 => 2,
            _ => 3,
        };
        campo(e, 0x0c1c, 0x0f00, grupo);
        let fc = match c {
            0..=48 => 0x494,
            49..=64 => 0x453,
            65..=116 => 0x452,
            _ => 0x412,
        };
        campo(e, 0x0860, 0x1ffe_0000, fc);
    }
    let idx = u32::from(s.sub & 0x0f);
    match s.ancho {
        0 => {
            let v = (e.regs.l32(0x08ac) & 0xffcf_fc00) | 0x1001_0000;
            e.regs.e32(0x08ac, v);
        }
        1 => {
            if s.sub == SUB_ARRIBA {
                e.regs.poner32(0x0a00, 0x10);
            } else {
                e.regs.quitar32(0x0a00, 0x10);
            }
            let v = (e.regs.l32(0x08ac) & 0xff3f_f300) | 0x2002_0000 | (idx << 2) | 1;
            e.regs.e32(0x08ac, v);
        }
        _ => {
            let v = (e.regs.l32(0x08ac) & 0xfcff_cf00) | 0x4004_0000 | (idx << 2) | 2;
            e.regs.e32(0x08ac, v);
        }
    }
    campo(e, 0x08c4, 1 << 30, 1);
}

/// La escala digital de salida que la fábrica ajustó por banda.
fn escala(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let n = r.efuse.escala[usize::from(s.g5)];
    let n = if n > 9 { 0 } else { n };
    let valor = [0x200, 0x16a, 0x101, 0x0b6][usize::from(n / 3)];
    campo(e, 0x0c1c, 0xffe0_0000, valor);
}

fn radio(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let c = s.central;
    let mut r18 = leer_rf(e, 0, 0x18, RF_TODO) & !(0x10300 | 0xff | 0x60000 | 0xc00);
    r18 |= if s.g5 { 0x10100 } else { 0 };
    r18 |= u32::from(c);
    if (100..=140).contains(&c) {
        r18 |= 0x20000;
    } else if c > 140 {
        r18 |= 0x40000;
    }
    r18 |= match s.ancho {
        1 => 0x800,
        2 => 0x400,
        _ => 0xc00,
    };
    if !s.g5 {
        conmutar(e, if r.btg { Salida::Btg } else { Salida::Wlg });
        escribir_rf(e, 0, 0xdf, 1 << 6, 1);
        escribir_rf(e, 0, 0x64, 0x0f, 0x0f);
    } else {
        conmutar(e, Salida::Wla);
        escribir_rf(e, 0, 0xdf, 1 << 6, 0);
    }
    escribir_rf(e, 0, 0x18, RF_TODO, r18);
    escribir_rf(e, 0, 0xb8, 0x80000, 0);
    escribir_rf(e, 0, 0xb8, 0x80000, 1);
}

pub fn sintonizar(e: &mut Equipo, r: &Radio, s: &Sintonia, norma_china: bool) -> Result<(), Fallo> {
    banda_base(e, r, s, norma_china);
    escala(e, r, s);
    canal::del_mac(e, s)?;
    radio(e, r, s);
    let (a, b, c, d) = match s.ancho {
        1 => (2, 2, 0, 0),
        2 => (2, 1, 0, 1),
        _ => (2, 2, 1, 0),
    };
    aplicar(e, &[(0x0948, 0x3000_0000, a), (0x094c, 0x3000_0000, b), (0x0c20, 0x8000_0000, c), (0x08f0, 0x8000_0000, d)]);
    e.regs.comprobar("sintonizar el canal")
}

/// Como el 8822B, con una sola cadena: la sección VHT acaba en su tasa 53.
pub fn poner_potencias(e: &mut Equipo, cadena: usize, indices: &[u8]) {
    if cadena != 0 {
        return;
    }
    for n in [0u32, 4, 8, 12, 16, 44, 48, 52] {
        let mut palabra = 0u32;
        for i in 0..4 {
            if n + i <= 53 {
                palabra |= u32::from(indices.get((n + i) as usize).copied().unwrap_or(0)) << (8 * i);
            }
        }
        e.regs.e32(0x1d00 + n, palabra);
    }
}

/// Equilibrio I/Q por el firmware; asociado, por segmentos para no cortar.
pub fn calibrar(e: &mut Equipo, segmentado: bool) -> Result<(), Fallo> {
    ordenes::calibrar_iq(e, false, segmentado)?;
    let listo = espera::hasta(6_000_000, || leer_rf(e, 0, 0x08, RF_TODO) == 0xabcde);
    escribir_rf(e, 0, 0x08, RF_TODO, 0);
    e.regs.comprobar("calibrar el equilibrio I/Q")?;
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no terminó la calibración I/Q"));
    }
    Ok(())
}
