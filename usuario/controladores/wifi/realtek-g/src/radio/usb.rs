//! La RTL8225 de los USB 8187 y 8187B.

use controlador::modulo::Diario;

use super::{Fabrica, anaparam, cck, escribir_8225, leer_8225, ms, ofdm};
use crate::bus::Tarjeta;
use crate::regs as r;
use crate::tablas as t_;

/// Parámetro analógico 2 con la radio encendida.
const ANAPARAM2_ON: u32 = 0x860c_7312;

fn tabla_radio(t: &dyn Tarjeta, f: &Fabrica, valores: &[u16]) {
    for (i, &v) in (0u8..).zip(valores.iter()) {
        escribir_8225(t, f, i, v);
    }
}

fn ganancias_rx(t: &dyn Tarjeta, f: &Fabrica, tabla: &[u16]) {
    for (i, &v) in (1u16..).zip(tabla.iter()) {
        escribir_8225(t, f, 1, i);
        escribir_8225(t, f, 2, v);
    }
}

fn agc(t: &dyn Tarjeta) {
    for (i, &v) in (0u32..).zip(t_::AGC.iter()) {
        ofdm(t, 0x0b, u32::from(v));
        ofdm(t, 0x0a, 0x80 + i);
    }
}

fn phy(t: &dyn Tarjeta, tabla: &[(u8, u32)]) {
    for &(reg, dato) in tabla {
        t.escribir_phy(reg, dato);
    }
}

/// La radio confirma que se calibró; si no, se reintenta una vez.
fn comprobar_calibracion(t: &dyn Tarjeta, f: &Fabrica, diario: &mut Diario) {
    if leer_8225(t, 6) & (1 << 7) != 0 {
        return;
    }
    escribir_8225(t, f, 0x02, 0x0c4d);
    ms(200);
    escribir_8225(t, f, 0x02, 0x044d);
    ms(100);
    if leer_8225(t, 6) & (1 << 7) == 0 {
        diario.avisar(alloc::format!("la calibración de la radio no terminó (registro 6 = {:#05x})", leer_8225(t, 6)));
    }
}

fn ganancias_8225(t: &dyn Tarjeta) {
    let g = |i: usize| u32::from(t_::GANANCIA[i]);
    ofdm(t, 0x0d, g(8));
    ofdm(t, 0x1b, g(10));
    ofdm(t, 0x1d, g(11));
    ofdm(t, 0x23, g(9));
}

pub fn iniciar_8225(t: &dyn Tarjeta, f: &Fabrica, diario: &mut Diario) {
    tabla_radio(t, f, &t_::RADIO_8225_USB);
    ms(100);
    escribir_8225(t, f, 0x2, 0xc4d);
    ms(200);
    escribir_8225(t, f, 0x2, 0x44d);
    ms(200);
    comprobar_calibracion(t, f, diario);
    escribir_8225(t, f, 0x0, 0x127);
    ganancias_rx(t, f, &t_::RXGAIN_BCD);
    escribir_8225(t, f, 0x0, 0x027);
    escribir_8225(t, f, 0x0, 0x22f);
    agc(t);
    ms(1);
    phy(t, &t_::PHY_8225_USB);
    ganancias_8225(t);
    t.escribir8(r::TESTR, 0x0d);
    potencia_8225(t, f, 1);
    cck(t, 0x10, 0x9b);
    ofdm(t, 0x26, 0x90);
    t.escribir8(r::TX_ANTENNA, 0x03);
    ms(1);
    t.escribir32(r::HSSI_PARA, 0x3dc0_0002);
    escribir_8225(t, f, 0x0c, 0x50);
    ganancias_8225(t);
    cck(t, 0x41, u32::from(t_::UMBRAL[2]));
}

pub fn iniciar_z2(t: &dyn Tarjeta, f: &Fabrica, diario: &mut Diario) {
    tabla_radio(t, f, &t_::RADIO_Z2_USB);
    ms(100);
    escribir_8225(t, f, 0x0, 0x1b7);
    ganancias_rx(t, f, &t_::RXGAIN_Z2_USB);
    escribir_8225(t, f, 0x3, 0x080);
    escribir_8225(t, f, 0x5, 0x004);
    escribir_8225(t, f, 0x0, 0x0b7);
    escribir_8225(t, f, 0x2, 0xc4d);
    ms(200);
    escribir_8225(t, f, 0x2, 0x44d);
    ms(100);
    comprobar_calibracion(t, f, diario);
    ms(200);
    escribir_8225(t, f, 0x0, 0x2bf);
    agc(t);
    ms(1);
    phy(t, &t_::PHY_Z2_USB);
    let g = |i: usize| u32::from(t_::GANANCIA_Z2[i]);
    ofdm(t, 0x0b, g(12));
    ofdm(t, 0x1b, g(13));
    ofdm(t, 0x1d, g(14));
    t.escribir8(r::TESTR, 0x0d);
    ms(1);
    potencia_z2(t, f, 1);
    cck(t, 0x10, 0x9b);
    ofdm(t, 0x26, 0x90);
    t.escribir8(r::TX_ANTENNA, 0x03);
    ms(1);
    t.escribir32(r::HSSI_PARA, 0x3dc0_0002);
}

pub fn iniciar_z2_b(t: &dyn Tarjeta, f: &Fabrica) {
    tabla_radio(t, f, &t_::RADIO_Z2_B);
    escribir_8225(t, f, 0x0, 0x1b7);
    ganancias_rx(t, f, &t_::RXGAIN_Z2_USB);
    for (reg, v) in [(0x3, 0x080), (0x5, 0x004), (0x0, 0x0b7), (0x2, 0xc4d), (0x2, 0x44d), (0x0, 0x2bf)] {
        escribir_8225(t, f, reg, v);
    }
    t.escribir8(r::TX_GAIN_CCK, 0x03);
    t.escribir8(r::TX_GAIN_OFDM, 0x07);
    t.escribir8(r::TX_ANTENNA, 0x03);
    ofdm(t, 0x80, 0x12);
    for (i, &v) in (0u32..).zip(t_::AGC_Z2_B.iter()) {
        ofdm(t, 0x0f, u32::from(v));
        ofdm(t, 0x0e, 0x80 + i);
        ofdm(t, 0x0e, 0);
    }
    ofdm(t, 0x80, 0x10);
    for (i, &v) in (0u8..).zip(t_::OFDM_Z2_B.iter()) {
        ofdm(t, i, u32::from(v));
    }
    ofdm(t, 0x97, 0x46);
    ofdm(t, 0xa4, 0xb6);
    ofdm(t, 0x85, 0xfc);
    cck(t, 0xc1, 0x88);
}

pub fn canal(t: &dyn Tarjeta, f: &Fabrica, canal: u8, potencia: fn(&dyn Tarjeta, &Fabrica, u8)) {
    potencia(t, f, canal);
    escribir_8225(t, f, 0x7, t_::CANAL_8225[usize::from(canal - 1)]);
    ms(10);
}

/// Los ocho coeficientes de CCK, desde `desde` en la tabla.
fn coeficientes(t: &dyn Tarjeta, tabla: &[u8], desde: usize) {
    for (i, &v) in (0x44u8..).zip(tabla.iter().skip(desde).take(8)) {
        cck(t, i, u32::from(v));
    }
}

pub fn potencia_8225(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    let v = f.potencia_de(canal);
    let cck_ = usize::from(v & 0xf).min(11);
    let ofdm_ = usize::from((v >> 4) & 0xff);
    let ofdm_ = if ofdm_ > 15 { 25 } else { ofdm_ + 10 };
    t.escribir8(r::TX_GAIN_CCK, t_::GANANCIA_TX[cck_ / 6] >> 1);
    let tabla = if canal == 14 { &t_::POTENCIA_CCK_14 } else { &t_::POTENCIA_CCK };
    coeficientes(t, tabla, (cck_ % 6) * 8);
    ms(1);
    anaparam(t, None, Some(ANAPARAM2_ON), None);
    ofdm(t, 2, 0x42);
    ofdm(t, 6, 0x00);
    ofdm(t, 8, 0x00);
    t.escribir8(r::TX_GAIN_OFDM, t_::GANANCIA_TX[ofdm_ / 6] >> 1);
    let coef = u32::from(t_::POTENCIA_OFDM[ofdm_ % 6]);
    ofdm(t, 5, coef);
    ofdm(t, 7, coef);
    ms(1);
}

fn ganancia_z2(i: usize) -> u8 {
    t_::GANANCIA_TX_Z2[i.min(t_::GANANCIA_TX_Z2.len() - 1)]
}

pub fn potencia_z2(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    let v = f.potencia_de(canal);
    let base = usize::from(f.potencia_base);
    let cck_ = (usize::from(v & 0xf) + (base & 0xf)).min(35);
    let ofdm_ = usize::from((v >> 4) & 0xff);
    let ofdm_ = ((if ofdm_ > 15 { 25 } else { ofdm_ + 10 }) + ((base >> 4) & 0xff)).min(35);
    let tabla: &[u8] = if canal == 14 { &t_::POTENCIA_CCK_Z2_14 } else { &t_::POTENCIA_CCK_Z2 };
    coeficientes(t, tabla, 0);
    t.escribir8(r::TX_GAIN_CCK, ganancia_z2(cck_));
    ms(1);
    anaparam(t, None, Some(ANAPARAM2_ON), None);
    for (reg, dato) in [(2, 0x42), (5, 0x00), (6, 0x40), (7, 0x00), (8, 0x40)] {
        ofdm(t, reg, dato);
    }
    t.escribir8(r::TX_GAIN_OFDM, ganancia_z2(ofdm_));
    ms(1);
}

pub fn potencia_z2_b(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    let v = f.potencia_de(canal);
    let base = usize::from(f.potencia_base);
    let b = f.rev_b;
    let cck_ = (usize::from(v & 0xf) + if b { 0 } else { 7 } + (base & 0xf)).min(35);
    let ofdm_ = usize::from((v >> 4) & 0xff);
    let ofdm_ = if ofdm_ > 15 {
        if b { 17 } else { 25 }
    } else {
        ofdm_ + if b { 2 } else { 10 }
    };
    let ofdm_ = (ofdm_ + ((base >> 4) & 0xf)).min(35);
    let tabla: &[u8] = if canal == 14 { &t_::POTENCIA_CCK_Z2_14 } else { &t_::POTENCIA_CCK_Z2 };
    let fila = match cck_ {
        _ if b && cck_ <= 6 => 0,
        _ if !b && cck_ <= 5 => 0,
        _ if cck_ <= 11 => 1,
        _ if b || cck_ <= 17 => 2,
        _ => 3,
    };
    coeficientes(t, tabla, fila * 8);
    t.escribir8(r::TX_GAIN_CCK, ganancia_z2(cck_) << 1);
    ms(1);
    t.escribir8(r::TX_GAIN_OFDM, ganancia_z2(ofdm_) << 1);
    let limite = match (b, ofdm_) {
        (true, 0..=11) => 0x60,
        (true, _) => 0x5c,
        (false, 0..=11) => 0x5c,
        (false, 12..=17) => 0x54,
        (false, _) => 0x50,
    };
    ofdm(t, 0x87, limite);
    ofdm(t, 0x89, limite);
    ms(1);
}
