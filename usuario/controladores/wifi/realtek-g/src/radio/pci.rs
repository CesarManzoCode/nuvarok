//! La RTL8225 de las PCI 8185.

use super::{Fabrica, anaparam, cck, configurando, escribir_8225, leer_8225, ms, ofdm};
use crate::bus::Tarjeta;
use crate::regs as r;
use crate::tablas as t_;

const ANAPARAM_ON: u32 = 0xa000_0b59;
const ANAPARAM2_ON: u32 = 0x860d_ec11;
const ANAPARAM_OFF: u32 = 0xa00b_eb59;
const ANAPARAM2_OFF: u32 = 0x840d_ec11;

/// Lo común de las dos variantes antes de escribir la radio.
fn preparar(t: &dyn Tarjeta, tiempos: u32) {
    anaparam(t, Some(ANAPARAM_ON), None, None);
    t.escribir16(r::RF_PINS_OUTPUT, 0x0480);
    t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
    t.escribir16(r::RF_PINS_SELECT, 0x0488);
    t.escribir8(r::GP_ENABLE, 0);
    let _ = t.leer8(r::EEPROM_CMD);
    ms(200);
    t.escribir8(r::GP_ENABLE, 0xff & !(1 << 6));
    t.escribir32(r::RF_TIMING, tiempos);
    let _ = t.leer16(r::BRSR);
    t.escribir16(r::BRSR, 0xffff);
    t.escribir32(r::RF_PARA, 0x0010_0044);
    configurando(t, || t.escribir8(r::CONFIG3, 0x44));
}

fn agc(t: &dyn Tarjeta) {
    for (i, &v) in (0u32..).zip(t_::AGC.iter()) {
        ofdm(t, 0x0b, u32::from(v));
        ms(1);
        ofdm(t, 0x0a, 0x80 + i);
        ms(1);
    }
}

fn phy(t: &dyn Tarjeta, tabla: &[(u8, u32)]) {
    for &(reg, dato) in tabla {
        t.escribir_phy(reg, dato);
        ms(1);
    }
}

fn ganancias_rx(t: &dyn Tarjeta, f: &Fabrica, tabla: &[u16]) {
    for (i, &v) in (1u16..).zip(tabla.iter()) {
        escribir_8225(t, f, 1, i);
        escribir_8225(t, f, 2, v);
    }
}

fn terminar(t: &dyn Tarjeta) {
    cck(t, 0x10, 0x9b);
    ms(1);
    ofdm(t, 0x26, 0x90);
    ms(1);
    t.escribir8(r::TX_ANTENNA, 0x03);
    ms(1);
    t.escribir32(r::HSSI_PARA, 0x15c0_0002);
    t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
}

pub fn iniciar_8225(t: &dyn Tarjeta, f: &Fabrica) {
    preparar(t, 0x000a_8008);
    for (i, &v) in (0u8..).zip(t_::RADIO_8225_PCI.iter()) {
        escribir_8225(t, f, i, v);
    }
    ms(1);
    escribir_8225(t, f, 0x2, 0xc4d);
    ms(100);
    escribir_8225(t, f, 0x0, 0x127);
    ganancias_rx(t, f, &t_::RXGAIN_BCD);
    escribir_8225(t, f, 0x0, 0x027);
    escribir_8225(t, f, 0x0, 0x22f);
    t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
    agc(t);
    ms(1);
    phy(t, &t_::PHY_8225_PCI);
    t.escribir8(r::TESTR, 0x0d);
    ms(1);
    potencia_8225(t, f, 1);
    terminar(t);
    escribir_8225(t, f, 0x0c, 0x50);
    let g = |i: usize| u32::from(t_::GANANCIA[i]);
    ofdm(t, 0x0d, g(16));
    ofdm(t, 0x23, g(17));
    ofdm(t, 0x1b, g(18));
    ofdm(t, 0x1d, g(19));
    cck(t, 0x41, u32::from(t_::UMBRAL[0]));
}

pub fn iniciar_z2(t: &dyn Tarjeta, f: &Fabrica) {
    preparar(t, 0x0008_8008);
    t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
    for (i, &v) in (0u8..).zip(t_::RADIO_Z2_PCI.iter()) {
        escribir_8225(t, f, i, v);
        ms(1);
    }
    ms(100);
    if leer_8225(t, 6) & (1 << 7) == 0 {
        escribir_8225(t, f, 0x02, 0x0c4d);
        ms(200);
        escribir_8225(t, f, 0x02, 0x044d);
        ms(100);
    }
    escribir_8225(t, f, 0x0, 0x1b7);
    escribir_8225(t, f, 0x3, 0x002);
    escribir_8225(t, f, 0x5, 0x004);
    ganancias_rx(t, f, &t_::RXGAIN_Z2_PCI);
    escribir_8225(t, f, 0x0, 0x0b7);
    ms(100);
    escribir_8225(t, f, 0x2, 0xc4d);
    ms(200);
    escribir_8225(t, f, 0x2, 0x44d);
    ms(100);
    escribir_8225(t, f, 0x00, 0x2bf);
    escribir_8225(t, f, 0xff, 0xffff);
    t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
    agc(t);
    ms(1);
    phy(t, &t_::PHY_Z2_PCI);
    t.escribir8(r::TESTR, 0x0d);
    ms(1);
    potencia_z2(t, f, 1);
    terminar(t);
}

pub fn canal(t: &dyn Tarjeta, f: &Fabrica, canal: u8, potencia: fn(&dyn Tarjeta, &Fabrica, u8)) {
    potencia(t, f, canal);
    escribir_8225(t, f, 0x7, t_::CANAL_8225[usize::from(canal - 1)]);
    ms(10);
}

pub fn potencia_8225(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    let v = f.potencia_de(canal);
    let cck_ = usize::from(v & 0xff).min(35);
    let ofdm_ = usize::from(v >> 8).min(35);
    t.escribir8(r::TX_GAIN_CCK, t_::GANANCIA_TX[cck_ / 6] >> 1);
    let tabla = if canal == 14 { &t_::POTENCIA_CCK_14 } else { &t_::POTENCIA_CCK };
    for (i, &c) in (0x44u8..).zip(tabla.iter().skip((cck_ % 6) * 8).take(8)) {
        cck(t, i, u32::from(c));
    }
    ms(1);
    anaparam(t, None, Some(ANAPARAM2_ON), None);
    t.escribir8(r::TX_GAIN_OFDM, t_::GANANCIA_TX[ofdm_ / 6] >> 1);
    let coef = u32::from(t_::POTENCIA_OFDM[ofdm_ % 6]);
    ofdm(t, 5, coef);
    ofdm(t, 7, coef);
    ms(1);
}

pub fn potencia_z2(t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
    let v = f.potencia_de(canal);
    let cck_ = (v & 0xff) as u8;
    let ofdm_ = (v >> 8) as u8;
    let tabla: &[u8; 8] = match () {
        _ if canal == 14 => &t_::POTENCIA_CCK_Z2_PCI_14,
        _ if cck_ == 12 => &t_::POTENCIA_CCK_Z2_PCI_B,
        _ if cck_ == 13 => &t_::POTENCIA_CCK_Z2_PCI_A,
        _ => &t_::POTENCIA_CCK_Z2_PCI,
    };
    for (i, &c) in (0x44u8..).zip(tabla.iter()) {
        cck(t, i, u32::from(c));
    }
    let mut ganancia = cck_.min(35);
    if ganancia == 13 || ganancia == 14 {
        ganancia = 12;
    }
    if ganancia >= 15 {
        ganancia -= 2;
    }
    t.escribir8(r::TX_GAIN_CCK, ganancia);
    let _ = t.leer8(r::TX_GAIN_CCK);
    ms(1);
    t.escribir8(r::TX_GAIN_OFDM, ofdm_.min(35));
    for (reg, dato) in [(2, 0x62), (5, 0x00), (6, 0x40), (7, 0x00), (8, 0x40)] {
        ofdm(t, reg, dato);
    }
    ms(1);
}

pub fn parar(t: &dyn Tarjeta, f: &Fabrica) {
    escribir_8225(t, f, 0x4, 0x1f);
    ms(1);
    anaparam(t, Some(ANAPARAM_OFF), Some(ANAPARAM2_OFF), None);
}
