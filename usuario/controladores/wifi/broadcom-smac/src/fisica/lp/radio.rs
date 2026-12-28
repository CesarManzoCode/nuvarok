//! La radio 2062 en 2,4 GHz: puesta en marcha, ancho de los filtros y cambio de
//! canal. El cristal de la BCM4312 es de 20 MHz y su PLL no se toca: las
//! cuentas parten de ahí.

use alloc::format;

use controlador::{Fallo, espera};

use super::tablas;
use crate::d11::D11;

/// Frecuencia del cristal, en kHz.
const CRISTAL_KHZ: u64 = 20_000;
/// Con un cristal de hasta 30 MHz no se divide la referencia.
const DIVISOR: u64 = 1;

const COMM2: u16 = 0x0002;
const PDN_CTL0: u16 = 0x0010;
const LGENA_TUNE0: u16 = 0x001E;
const LGENA_TUNE2: u16 = 0x0020;
const LGENA_TUNE3: u16 = 0x0021;
const LGENA_CTL5: u16 = 0x0024;
const LGENA_CTL6: u16 = 0x0025;
pub const RXBB_CALIB2: u16 = 0x003A;
const TX_CTL3: u16 = 0x0048;
pub const TX_CTL_A: u16 = 0x004F;
const TX_TUNE: u16 = 0x0052;
const TX_PAD: u16 = 0x0053;
const TX_PGA: u16 = 0x0054;
const TSSI_CTL0: u16 = 0x0057;
const CALIB_TS: u16 = 0x005D;
const BG_CTL1: u16 = 0x4015;
const LGENG_CTL1: u16 = 0x4018;
const PLL_CTL1: u16 = 0x4035;
const PLL_CTL2: u16 = 0x4036;
const PLL_CTL3: u16 = 0x4037;
const PLL_CTL7: u16 = 0x403B;
const PLL_CTL8: u16 = 0x403C;
const PLL_CTL9: u16 = 0x403D;
const PLL_CTL10: u16 = 0x403E;
const PLL_CTL11: u16 = 0x403F;
const PLL_CTL14: u16 = 0x4042;
const PLL_CTL18: u16 = 0x4046;
const PLL_CTL19: u16 = 0x4047;
const PLL_CTL21: u16 = 0x4049;
const PLL_CTL23: u16 = 0x404B;
const PLL_CTL24: u16 = 0x404C;
const PLL_CTL26: u16 = 0x404E;
const PLL_CTL33: u16 = 0x4055;
const PLL_CTL34: u16 = 0x4056;
const RXG_CNT16: u16 = 0x4067;

/// El PLL no enganchó.
const PLL_SUELTO: u16 = 0x0010;

/// Deja la radio con sus valores de partida y su referencia ajustada al
/// cristal. `rev` es la de la capa física.
pub fn iniciar(d: &D11, rev: u8) {
    for &(reg, v) in &tablas::RADIO_2062 {
        d.pon_rad(reg, v);
    }
    for reg in TX_CTL3..TX_CTL3 + 4 {
        d.pon_rad(reg, 0);
    }
    d.pon_rad(PDN_CTL0, 0x40);
    d.pon_rad(PDN_CTL0, 0);
    d.pon_rad(CALIB_TS, 0x10);
    d.pon_rad(CALIB_TS, 0);
    if rev > 0 {
        d.pon_rad(BG_CTL1, d.rad(COMM2) >> 1 | 0x80);
    }
    d.rad_o(TSSI_CTL0, 0x0001);
    d.rad_y(PLL_CTL1, !0x0004);

    let cristal = CRISTAL_KHZ * 1000;
    let v = (800_000_000 * DIVISOR + cristal) / (2 * cristal) - 8;
    d.pon_rad(PLL_CTL7, (v & 0xFF) as u16);
    let v = (100 * cristal + 16_000_000 * DIVISOR) / (32_000_000 * DIVISOR) - 1;
    d.pon_rad(PLL_CTL18, (v & 0xFF) as u16);
    let v = (2 * cristal + 1_000_000 * DIVISOR) / (2_000_000 * DIVISOR) - 1;
    d.pon_rad(PLL_CTL19, (v & 0xFF) as u16);
    // Los coeficientes del filtro del PLL para una referencia de 20 MHz.
    d.pon_rad(PLL_CTL8, 0x11);
    d.pon_rad(PLL_CTL9, 0x11);
    d.pon_rad(PLL_CTL10, 14);
    d.pon_rad(PLL_CTL11, 9);
}

/// Aplica a los filtros el resultado de la calibración RC.
pub fn poner_rc(d: &D11, rev: u8, rc: u8) {
    let mut c = (rc & 0x1F) >> 1;
    if rev == 1 {
        c = c.saturating_add(5).min(15);
    }
    d.pon_rad(RXBB_CALIB2, u16::from(rc.saturating_sub(4).max(0x80)));
    d.pon_rad(TX_CTL_A, u16::from(c | 0x80));
    d.pon_rad(RXG_CNT16, u16::from((rc & 0x1F) >> 2 | 0x80));
}

fn soltar_polarizacion(d: &D11) {
    d.pon_rad(PLL_CTL2, 0xFF);
    espera::pausa_us(20);
    d.pon_rad(PLL_CTL2, 0);
    espera::pausa_us(5);
}

fn calibrar_oscilador(d: &D11) {
    d.pon_rad(PLL_CTL21, 0x42);
    d.pon_rad(PLL_CTL21, 0x62);
    espera::pausa_us(200);
}

/// Sintoniza la radio en el canal `canal` (1 a 14) de `frecuencia` MHz.
pub fn sintonizar(d: &D11, canal: u8, frecuencia: u16) -> Result<(), Fallo> {
    let Some(r) = usize::from(canal).checked_sub(1).and_then(|i| tablas::CANALES.get(i)) else {
        return Err(Fallo::no_soportado(&format!("el canal {canal} con la radio 2062")));
    };
    d.rad_o(PLL_CTL14, 0x04);
    let destinos = [LGENA_TUNE0, LGENA_TUNE2, LGENA_TUNE3, TX_TUNE, LGENG_CTL1, LGENA_CTL5, LGENA_CTL6, TX_PGA, TX_PAD];
    for (&reg, &v) in destinos.iter().zip(r) {
        d.pon_rad(reg, u16::from(v));
    }
    d.pon_rad(PLL_CTL33, 0xCC);
    d.pon_rad(PLL_CTL34, 0x07);
    soltar_polarizacion(d);

    // El divisor del oscilador (al doble de la portadora), en parte entera y
    // tres bytes de fracción.
    let referencia = CRISTAL_KHZ;
    let objetivo = DIVISOR * 1000 * u64::from(frecuencia) * 2;
    let paso = 48 * referencia;
    d.pon_rad(PLL_CTL26, (objetivo / paso) as u16);
    let mut resto = objetivo % paso;
    for i in 1..=3 {
        let v = resto * 0x100;
        resto = v % paso;
        let ultimo = if i == 3 { 2 * resto / paso } else { 0 };
        d.pon_rad(PLL_CTL26 + i, (v / paso + ultimo) as u16);
    }
    let divisor = u64::from(d.rad(PLL_CTL19));
    let v = (2 * objetivo * (divisor + 1) + 3 * referencia) / (6 * referencia);
    d.pon_rad(PLL_CTL23, (v >> 8) as u16 + 16);
    d.pon_rad(PLL_CTL24, (v & 0xFF) as u16);

    calibrar_oscilador(d);
    let mut enganchado = d.rad(PLL_CTL3) & PLL_SUELTO == 0;
    if !enganchado {
        d.pon_rad(PLL_CTL33, 0xFC);
        d.pon_rad(PLL_CTL34, 0);
        soltar_polarizacion(d);
        calibrar_oscilador(d);
        enganchado = d.rad(PLL_CTL3) & PLL_SUELTO == 0;
    }
    d.rad_y(PLL_CTL14, !0x04);
    if !enganchado {
        return Err(Fallo::protocolo(format!("el PLL de la radio 2062 no enganchó en el canal {canal}")));
    }
    Ok(())
}
