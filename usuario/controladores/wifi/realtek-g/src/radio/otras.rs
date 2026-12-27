//! Las radios de las 8180: Philips SA2400, Maxim MAX2820 y GCT GRF5101.

use super::{Fabrica, Radio, anaparam, ms};
use crate::bus::Tarjeta;
use crate::regs as r;
use crate::tablas as t_;

/// Bit del parámetro analógico que apaga el conversor de envío.
const TXDACOFF: u32 = 1 << 27;
const PWR0_MASCARA: u32 = 0x07 << 28;
const PWR1_MASCARA: u32 = 0x7f << 20;
/// La radio tiene la parte analógica en el propio chip.
const PARAMETRO_ANALOGICO: u16 = 1 << 0;
const PARAMETRO_ANTENA_B: u16 = 1 << 1;

/// Registro de antena del PHY para cada radio.
fn antena(t: &dyn Tarjeta, f: &Fabrica, canal: u8, base: u8) {
    let mut v = base;
    if f.parametros_rf & PARAMETRO_ANTENA_B != 0 {
        v |= 0x40;
    }
    if canal == 14 {
        v |= 0x0c;
    }
    t.escribir_phy(0x10, u32::from(v));
}

fn phy(t: &dyn Tarjeta, lista: &[(u8, u8)]) {
    for &(reg, v) in lista {
        t.escribir_phy(reg, u32::from(v));
    }
}

/// El 0x12 elige la diversidad de antena.
fn diversidad(t: &dyn Tarjeta, con: u8, sin: u8) {
    let v = if t.leer8(r::CONFIG2) & r::CONFIG2_DIVERSIDAD != 0 { con } else { sin };
    t.escribir_phy(0x12, u32::from(v));
}

fn escribir_sa2400(t: &dyn Tarjeta, registro: u8, dato: u32) {
    let v = 0xb000_0000 | (u32::from(registro & 0xf) << 24) | (dato & 0x00ff_ffff);
    t.escribir32(r::RF_PINS_OUTPUT, v);
    ms(3);
}

fn sintonizar_sa2400(t: &dyn Tarjeta, canal: u8) {
    escribir_sa2400(t, 0, t_::CANAL_SA2400[usize::from(canal - 1)]);
    escribir_sa2400(t, 1, 0xbb50);
    escribir_sa2400(t, 2, 0x80);
    escribir_sa2400(t, 3, 0);
}

pub fn iniciar_sa2400(t: &dyn Tarjeta, f: &Fabrica) {
    let analogico = f.parametros_rf & PARAMETRO_ANALOGICO != 0;
    let mut p = f.anaparam & !(TXDACOFF | PWR1_MASCARA | PWR0_MASCARA);
    let firdac;
    if analogico {
        p |= 0x28 << 20;
        firdac = 0;
    } else {
        p |= (0x8 << 20) | (0x3 << 28);
        firdac = 1 << 7;
    }
    anaparam(t, Some(p), None, None);
    sintonizar_sa2400(t, 1);
    escribir_sa2400(t, 4, 0x19340 | firdac);
    escribir_sa2400(t, 5, 0x1dfb | ((85 - 54) << 15));
    escribir_sa2400(t, 4, 0x19348 | firdac);
    if !analogico {
        escribir_sa2400(t, 4, 0x1938c);
    }
    escribir_sa2400(t, 4, 0x19340 | firdac);
    sintonizar_sa2400(t, 1);
    escribir_sa2400(t, 4, 0x19344 | firdac);
    escribir_sa2400(t, 6, 0x13ff | (1 << 23));
    escribir_sa2400(t, 8, 0);
    if analogico {
        anaparam(t, Some(p | TXDACOFF), None, None);
        let conf = t.leer32(r::TX_CONF);
        t.escribir32(r::TX_CONF, conf | r::TX_CONF_LAZO_CONTINUO);
        escribir_sa2400(t, 4, 0x19341);
        escribir_sa2400(t, 4, 0x19345);
        t.escribir32(r::TX_CONF, conf);
        anaparam(t, Some(p), None, None);
    }
    escribir_sa2400(t, 4, 0x19341 | firdac);
    phy(t, &[(0, 0x98), (3, 0x38), (4, 0xe0), (5, 0x90), (6, 0x1a), (7, 0x64)]);
    antena(t, f, 1, 0x91);
    phy(t, &[(0x11, 0x80)]);
    diversidad(t, 0xc7, 0x47);
    phy(t, &[(0x13, 0x90 | f.umbral_portadora), (0x19, 0), (0x1a, 0xa0)]);
}

pub fn canal_sa2400(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    escribir_sa2400(t, 7, u32::from(f.potencia_de(canal) & 0xff));
    antena(t, f, canal, 0x91);
    sintonizar_sa2400(t, canal);
}

pub fn parar_sa2400(t: &dyn Tarjeta) {
    escribir_sa2400(t, 4, 0);
}

fn escribir_max2820(t: &dyn Tarjeta, registro: u8, dato: u32) {
    let v = ((((0x90 + (dato & 0xf)) << 16) + u32::from(registro)) << 8) + ((dato >> 4) & 0xff);
    t.escribir32(r::RF_PINS_OUTPUT, v);
    ms(1);
}

/// La antena de la radio de Maxim.
const ANTENA_MAXIM: u8 = 0xb3;

pub fn canal_max2820(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    t.escribir_phy(3, u32::from(f.potencia_de(canal) & 0xff));
    antena(t, f, canal, ANTENA_MAXIM);
    escribir_max2820(t, 3, t_::CANAL_MAX2820[usize::from(canal - 1)]);
}

pub fn iniciar_max2820(t: &dyn Tarjeta, f: &Fabrica) {
    escribir_max2820(t, 0, 0x007);
    escribir_max2820(t, 1, 0x01e);
    escribir_max2820(t, 2, 0x001);
    canal_max2820(t, f, 1);
    escribir_max2820(t, 4, 0x313);
    escribir_max2820(t, 5, 0x00f);
    phy(t, &[(0, 0x88), (3, 0x08), (4, 0xf8), (5, 0x90), (6, 0x1a), (7, 0x64)]);
    antena(t, f, 1, ANTENA_MAXIM);
    phy(t, &[(0x11, 0x88)]);
    diversidad(t, 0xc7, 0x47);
    phy(t, &[(0x13, 0x9b), (0x19, 0), (0x1a, 0x9f)]);
    canal_max2820(t, f, 1);
}

pub fn parar_max2820(t: &dyn Tarjeta) {
    t.escribir_phy(3, 0x8);
    escribir_max2820(t, 1, 0);
}

/// La radio de GCT recibe cada grupo de cuatro bits invertido.
fn escribir_grf5101(t: &dyn Tarjeta, registro: u8, dato: u32) {
    let al_reves = |n: u32| (n & 0xf).reverse_bits() >> 28;
    let mut v = al_reves(dato >> 8);
    v |= al_reves(dato >> 4) << 4;
    v |= al_reves(dato) << 8;
    v |= al_reves(u32::from(registro >> 1)) << 12;
    v |= u32::from(registro & 1) << 16;
    v |= al_reves(dato >> 12) << 24;
    v |= 0x9000_0000;
    t.escribir32(r::RF_PINS_OUTPUT, v);
    ms(3);
}

/// La antena de la radio de GCT.
const ANTENA_GRF: u8 = 0xa3;

pub fn canal_grf5101(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    escribir_grf5101(t, 0x15, 0x0);
    escribir_grf5101(t, 0x06, u32::from(f.potencia_de(canal) & 0xff));
    escribir_grf5101(t, 0x15, 0x10);
    escribir_grf5101(t, 0x15, 0x0);
    escribir_grf5101(t, 0x07, 0x0);
    escribir_grf5101(t, 0x0b, u32::from(canal - 1));
    escribir_grf5101(t, 0x07, 0x1000);
    antena(t, f, canal, ANTENA_GRF);
}

pub fn iniciar_grf5101(t: &dyn Tarjeta, f: &Fabrica) {
    anaparam(t, Some(f.anaparam), None, None);
    for v in [0x0, 0x0, 0x40, 0x60, 0x61, 0x61] {
        escribir_grf5101(t, 0x1f, v);
    }
    escribir_grf5101(t, 0x00, 0xae4);
    for v in [0x1, 0x41, 0x61] {
        escribir_grf5101(t, 0x1f, v);
    }
    let resto = [
        (0x01, 0x1a23),
        (0x02, 0x4971),
        (0x03, 0x41de),
        (0x04, 0x2d80),
        (0x05, 0x68ff),
        (0x06, 0x0),
        (0x07, 0x0),
        (0x08, 0x7533),
        (0x09, 0xc401),
        (0x0a, 0x0),
        (0x0c, 0x1c7),
        (0x0d, 0x29d3),
        (0x0e, 0x2e8),
        (0x10, 0x192),
        (0x11, 0x248),
        (0x12, 0x0),
        (0x13, 0x20c4),
        (0x14, 0xf4fc),
        (0x15, 0x0),
        (0x16, 0x1500),
        (0x07, 0x1000),
    ];
    for (reg, v) in resto {
        escribir_grf5101(t, reg, v);
    }
    phy(t, &[(0, 0xa8), (3, 0x0), (4, 0xc0), (5, 0x90), (6, 0x1e), (7, 0x64)]);
    antena(t, f, 1, ANTENA_GRF);
    phy(t, &[(0x11, 0x88)]);
    diversidad(t, 0xc0, 0x40);
    phy(t, &[(0x13, 0x90 | f.umbral_portadora), (0x19, 0), (0x1a, 0xa0), (0x1b, 0x44)]);
}

pub fn parar_grf5101(t: &dyn Tarjeta, f: &Fabrica) {
    anaparam(t, Some((f.anaparam & 0x000f_ffff) | 0x3f90_0000), None, None);
    escribir_grf5101(t, 0x07, 0x0);
    escribir_grf5101(t, 0x1f, 0x45);
    escribir_grf5101(t, 0x1f, 0x5);
    escribir_grf5101(t, 0x00, 0x8e4);
}

/// Las 8180 dan una señal relativa de 0 a 65; se la pasa a dBm de forma lineal
/// entre −95 y −30.
pub fn senal(radio: Radio, agc: u8, sq: u8) -> i8 {
    let relativa = match radio {
        Radio::Sa2400 => match sq {
            0x80 => 1,
            79.. => 32,
            _ => 65 * u32::from(t_::RSSI_SA2400[usize::from(sq)]) / 100,
        },
        Radio::Max2820 => {
            let v = u32::from(agc >> 1) + if agc & 1 != 0 { 76 } else { 66 };
            65 * v / 100
        }
        _ => {
            if agc > 60 {
                65
            } else {
                65 * u32::from(agc) / 60
            }
        }
    };
    (-95 + relativa.min(65) as i32) as i8
}
