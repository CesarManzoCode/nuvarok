//! Sintonizar: el sintetizador de cada radio, las antenas, la potencia por
//! tasa, el control de ganancia y las calibraciones que se repiten.

use alloc::format;

use controlador::{Fallo, espera};
use mediatek_wifi::registros::Bus;

use crate::acceso::*;
use crate::canales as c;
use crate::chip::*;
use crate::eeprom::{self, CANALES_5G};
use crate::regs as r;

/// Los bits de `TX_PIN_CFG` que dejan los amplificadores como están.
const PA_APAGADOS: u32 = 0xfcff_fff0;
/// Tope del registro de potencia en 2,4 y 5 GHz (RF3290, 53xx y 5592).
const TOPE_2G: i8 = 0x27;
const TOPE_5G: i8 = 0x2b;
/// Lo que se anuncia que transmite el chip, en dBm.
pub const POTENCIA_MAXIMA: i8 = 20;

/// Los registros de potencia por tasa del RT3593: 0 a 9 y las extensiones 0 a
/// 4, que llevan la tercera cadena.
const REGISTROS_3593: [u32; 15] =
    [0x1314, 0x1318, 0x131c, 0x1320, 0x1324, 0x1384, 0x1388, 0x13d4, 0x13d8, 0x13dc, 0x1390, 0x1394, 0x1398, 0x139c, 0x13a0];

/// Dónde va cada valor de la EEPROM de un RT3593: (palabra, medio byte, destinos),
/// y cada destino es (registro de la lista, medios bytes que lo llevan).
type Destinos = (usize, u32, &'static [(usize, u8)]);
const TASAS_3593: &[Destinos] = &[
    // CCK 1 y 5,5; OFDM 6 y 12.
    (0, 0, &[(0, 0x03), (10, 0x01)]),
    (0, 1, &[(0, 0x0c), (10, 0x04)]),
    (0, 2, &[(0, 0x30), (10, 0x10)]),
    (0, 3, &[(0, 0xc0), (10, 0x40)]),
    // OFDM 24, 48 y 54.
    (1, 0, &[(1, 0x03), (11, 0x01)]),
    (1, 1, &[(1, 0x0c), (11, 0x04)]),
    (1, 2, &[(7, 0x07)]),
    // MCS 0, 2, 4 y 6.
    (2, 0, &[(1, 0x30), (11, 0x10)]),
    (2, 1, &[(1, 0xc0), (11, 0x40)]),
    (2, 2, &[(2, 0x03), (12, 0x01)]),
    (2, 3, &[(2, 0x0c), (12, 0x04)]),
    // MCS 7, 8, 10 y 12.
    (3, 0, &[(7, 0x70)]),
    (3, 1, &[(2, 0x30), (12, 0x10)]),
    (3, 2, &[(2, 0xc0), (12, 0x40)]),
    (3, 3, &[(3, 0x03), (13, 0x01)]),
    // MCS 14, 15, 16 y 18.
    (4, 0, &[(3, 0x0c), (13, 0x04)]),
    (4, 1, &[(8, 0x07)]),
    (4, 2, &[(5, 0x07)]),
    (4, 3, &[(5, 0x70)]),
    // MCS 20, 22 y 23.
    (5, 0, &[(6, 0x07)]),
    (5, 1, &[(6, 0x70)]),
    (5, 2, &[(8, 0x70)]),
    // STBC.
    (6, 0, &[(3, 0x30), (13, 0x10)]),
    (6, 1, &[(3, 0xc0), (13, 0x40)]),
    (6, 2, &[(4, 0x03), (14, 0x01)]),
    (6, 3, &[(4, 0x0c), (14, 0x04)]),
    (7, 0, &[(9, 0x07)]),
];

/// Cómo está sintonizada la radio.
#[derive(Clone, Copy)]
pub struct Sintonia {
    /// El número del canal del centro (el primario en 20 MHz).
    pub centro: u16,
    pub ancho40: bool,
    /// El secundario está debajo del primario.
    pub debajo: bool,
    /// Lo más que deja radiar la regla del país, en dBm.
    pub region: i8,
}

/// El lugar del canal en las tablas.
fn indice(numero: u16) -> Option<usize> {
    match numero {
        1..=14 => Some(usize::from(numero) - 1),
        _ => CANALES_5G.iter().position(|&n| n == numero).map(|i| 14 + i),
    }
}

impl Chip {
    fn lna(&self, s: &Sintonia) -> u8 {
        self.ee.lna(s.centro)
    }

    fn radio_2xxx(&mut self, i: usize, s: &Sintonia, p1: i8, p2: i8) {
        let [rf1, mut rf2, mut rf3, mut rf4] = c::RF2XXX[i];
        // Ajuste del cristal en RF4, bits 20:15.
        rf4 = rf4 & !0x001f_8000 | u32::from(self.ee.frecuencia() & 0x3f) << 15;
        if self.tx == 1 {
            rf2 |= 0x4000;
        }
        match self.rx {
            1 => rf2 |= 0x0002_0000 | 0x40,
            2 => rf2 |= 0x40,
            _ => {}
        }
        if s.centro > 14 {
            // Por debajo de 0 dBm se suma 7 y se quita la marca de +7.
            let a = |p: i8| if p >= 0 { (p as u32, true) } else { ((p + 7) as u32, false) };
            let (v1, mas1) = a(p1);
            let (v2, mas2) = a(p2);
            rf3 = rf3 & !0x3e00 | (v1 & 0xf) << 10 | u32::from(mas1) << 9;
            rf4 = rf4 & !0x07c0 | (v2 & 0xf) << 7 | u32::from(mas2) << 6;
        } else {
            rf3 = rf3 & !0x3e00 | (p1 as u32 & 0x1f) << 9;
            rf4 = rf4 & !0x07c0 | (p2 as u32 & 0x1f) << 6;
        }
        rf4 = rf4 & !0x0020_0000 | u32::from(s.ancho40) << 21;
        let m = &mut *self.m;
        for (vuelta, marca) in [0, 4, 0].into_iter().enumerate() {
            for v in [rf1, rf2, rf3 & !4 | marca, rf4] {
                rf_viejo(m, v);
            }
            if vuelta < 2 {
                espera::pausa_us(200);
            }
        }
    }

    /// RF2020, 3020, 3021, 3022 y 3320.
    fn radio_3xxx(&mut self, i: usize, s: &Sintonia, p1: i8, p2: i8) {
        let [n, rr, k] = c::RF3XXX[i];
        let (rx, tx, rt) = (self.rx, self.tx, self.rt);
        let calib = self.filtro[usize::from(s.ancho40)];
        let frecuencia = self.ee.frecuencia();
        let m = &mut *self.m;
        rf_escribir(m, 2, n);
        rf_cambiar(m, 3, 0x0f, k & 0x0f);
        rf_cambiar(m, 6, 0x03, rr & 0x03);
        rf_cambiar(m, 12, 0x1f, p1 as u8 & 0x1f);
        rf_cambiar(m, 13, 0x1f, p2 as u8 & 0x1f);
        // Se apagan las cadenas que no hay.
        let apagar = u8::from(rx <= 1) << 4 | u8::from(rx <= 2) << 6 | u8::from(tx <= 1) << 5 | u8::from(tx <= 2) << 7;
        rf_cambiar(m, 1, 0xfc, apagar);
        rf_cambiar(m, 23, 0x7f, frecuencia & 0x7f);
        let (calib_tx, calib_rx) = match (rt == RT3390, s.ancho40) {
            (true, true) => (0x68, 0x6f),
            (true, false) => (0x4f, 0x4f),
            (false, _) => (calib, calib),
        };
        rf_cambiar(m, 24, 0x7f, calib_tx & 0x7f);
        rf_cambiar(m, 31, 0x7f, calib_rx & 0x7f);
        rf_cambiar(m, 7, 0, 0x01);
        let v = rf_leer(m, 30) | 0x80;
        rf_escribir(m, 30, v);
        espera::pausa_ms(1);
        rf_escribir(m, 30, v & !0x80);
    }

    fn radio_3052(&mut self, i: usize, s: &Sintonia, p1: i8, p2: i8) {
        let [n, rr, k] = c::RF3XXX[i];
        let (rx, tx) = (self.rx, self.tx);
        let calib = self.filtro[usize::from(s.ancho40)];
        let frecuencia = self.ee.frecuencia();
        let bluetooth = self.ee.convive_con_bluetooth();
        let mezclador = [self.ee.mezclador(false), self.ee.mezclador(true)];
        let [bbp25, bbp26] = self.bbp25_26;
        let bajo = s.centro <= 14;
        let (p1, p2) = (p1 as u8, p2 as u8);
        let m = &mut *self.m;
        bbp_escribir(m, 25, if bajo { bbp25 } else { 0x09 });
        bbp_escribir(m, 26, if bajo { bbp26 } else { 0xff });
        rf_escribir(m, 2, n);
        rf_escribir(m, 3, k);
        rf_cambiar(m, 6, 0x0f, (rr & 0x03) | if bajo { 2 << 2 } else { 1 << 2 });
        rf_cambiar(m, 5, 0x0c, if bajo { 1 << 2 } else { 2 << 2 });
        for (registro, p) in [(12, p1), (13, p2)] {
            let v = if bajo { 3 << 5 | p & 0x1f } else { 7 << 5 | ((p & 3) | (p & 0xc) << 1) & 0x1f };
            rf_escribir(m, registro, v);
        }
        let mut apagar = 0u8;
        if bluetooth {
            if bajo {
                apagar |= 0x04 | 0x08;
            }
            apagar |= 0x40 | 0x80;
        } else {
            apagar |= match tx {
                1 => 0x20 | 0x80,
                2 => 0x80,
                _ => 0,
            };
            apagar |= match rx {
                1 => 0x10 | 0x40,
                2 => 0x40,
                _ => 0,
            };
        }
        rf_cambiar(m, 1, 0xfc, apagar);
        rf_cambiar(m, 23, 0x7f, frecuencia & 0x7f);
        rf_escribir(m, 24, calib);
        rf_escribir(m, 31, calib);
        if bajo {
            rf_tabla(m, &[(7, 0xd8), (9, 0xc3), (10, 0xf1), (11, 0xb9), (15, 0x53), (16, 0x4c | mezclador[0]), (17, 0x23), (19, 0x93), (20, 0xb3), (25, 0x15), (26, 0x85), (27, 0x00), (29, 0x9b)]);
        } else {
            rf_cambiar(m, 7, 0x04 | 0x08 | 0x10 | 0xc0, 0x04 | 0x10);
            rf_tabla(m, &[(9, 0xc0), (10, 0xf1), (11, 0x00), (15, 0x43), (16, 0x7a | mezclador[1]), (17, 0x23)]);
            let (v19, v20, v25) = match s.centro {
                0..=64 => (0xb7, 0xf6, 0x3d),
                65..=128 => (0x74, 0xf4, 0x01),
                _ => (0x72, 0xf3, 0x01),
            };
            rf_tabla(m, &[(19, v19), (20, v20), (25, v25), (26, 0x87), (27, 0x01), (29, 0x9f)]);
        }
        // GPIO 7 elige la banda.
        let v = m.leer(r::GPIO_CTRL) & !(0x8000 | 0x80);
        m.escribir(r::GPIO_CTRL, v | if bajo { 0x80 } else { 0 });
        rf_cambiar(m, 7, 0, 0x01);
    }

    /// Lo común de RF3070, 3290 y 53xx: canal en RFCSR 8, 9 y 11.
    /// RF3053, la de tres cadenas.
    fn radio_3053(&mut self, i: usize, s: &Sintonia, p1: i8, p2: i8) {
        let [n, rr, k] = c::RF3XXX[i];
        let (rx, tx) = (self.rx, self.tx);
        let p3 = self.ee.potencia_tercera(s.centro);
        let filtro = self.filtro[usize::from(s.ancho40)];
        let bajo = s.centro <= 14;
        let [bbp25, bbp26] = if bajo { self.bbp25_26 } else { [0x09, 0xff] };
        let m = &mut *self.m;
        // Sin ajuste fino de potencia por cadena.
        bbp_escribir(m, 109, 0);
        bbp_cambiar(m, 110, 0x0f, 0);
        // Corrección de fase IQ.
        bbp_escribir(m, 25, bbp25);
        bbp_escribir(m, 26, bbp26);
        rf_escribir(m, 8, n);
        rf_escribir(m, 9, k & 0x0f);
        rf_cambiar(m, 11, 0x03, rr & 0x03);
        rf_cambiar(m, 11, 0x0c, if bajo { 0x04 } else { 0x08 } | 0x40);
        for (registro, p) in [(53, p1), (55, p2), (54, p3)] {
            let p = p as u8;
            if bajo {
                rf_escribir(m, registro, p & 0x1f);
            } else {
                rf_cambiar(m, registro, 0x3f, (p & 0x18) << 1 | p & 7);
            }
        }
        // Las cadenas que hay, con el PLL y el bloque de radio encendidos.
        let mut r1 = 0x03u8;
        for cadena in 0..3 {
            r1 |= u8::from(rx > cadena) << (2 + 2 * cadena) | u8::from(tx > cadena) << (3 + 2 * cadena);
        }
        let v = rf_leer(m, 1) & !0xfc | r1;
        rf_escribir(m, 1, v);
        self.ajustar_frecuencia();
        let m = &mut *self.m;
        let h20m = filtro & 0x20 != 0;
        rf_escribir(m, 31, if bajo { 0xa0 } else { 0x80 });
        rf_cambiar(m, 30, 0x06, if h20m { 0x06 } else { 0 });
        rf_cambiar(m, 36, 0x80, if bajo { 0x80 } else { 0 });
        rf_escribir(m, 34, if bajo { 0x3c } else { 0x20 });
        rf_escribir(m, 12, if bajo { 0x1a } else { 0x12 });
        rf_cambiar(m, 6, 0xc0, if matches!(s.centro, 36..=128) { 0x80 } else { 0x40 });
        rf_cambiar(m, 30, 0x18, 0x10);
        rf_escribir(m, 46, 0x60);
        rf_escribir(m, 10, if bajo { 0xd3 } else { 0xd8 });
        rf_escribir(m, 13, if bajo { 0x12 } else { 0x23 });
        rf_cambiar(m, 51, 0x03, 0x01);
        rf_cambiar(m, 51, 0xfc, if bajo { 5 << 2 | 3 << 5 } else { 4 << 2 | 2 << 5 });
        rf_cambiar(m, 49, 0x1c, if bajo { 3 << 2 } else { 2 << 2 });
        rf_cambiar(m, 50, 0x20, 0);
        rf_cambiar(m, 57, 0xfc, if bajo { 0x1b << 2 } else { 0x0f << 2 });
        rf_escribir(m, 44, if bajo { 0x93 } else { 0x9b });
        rf_escribir(m, 52, if bajo { 0x45 } else { 0x05 });
        // Calibrar el oscilador.
        rf_cambiar(m, 3, 0, if bajo { 0x80 } else { 0xbe });
        let (r39, r45) = match s.centro {
            1..=14 => (0x23, 0xbb),
            36..=64 => (0x36, 0xeb),
            100..=128 => (0x32, 0xb3),
            _ => (0x30, 0x9b),
        };
        rf_escribir(m, 39, r39);
        rf_escribir(m, 45, r45);
    }

    /// El cambio de canal del BBP, los amplificadores y el AGC del RT3593.
    fn bandas_3593(&mut self, s: &Sintonia, lna: u8) {
        let bajo = s.centro <= 14;
        let (lna_2g, lna_5g) = (self.ee.lna_externo_2g(), self.ee.lna_externo_5g());
        let m = &mut *self.m;
        bbp_escribir(m, 70, if bajo { 0x0a } else { 0 });
        bbp_escribir(m, 105, if s.ancho40 { 0x04 } else { 0x34 });
        for reg in [62, 63, 64] {
            bbp_escribir(m, reg, 0x37u8.wrapping_sub(lna));
        }
        bbp_escribir(m, 77, 0x98);
        bbp_escribir(m, 82, if bajo { 0x62 } else { 0x82 });
        bbp_escribir(m, 75, if (bajo && lna_2g) || (!bajo && lna_5g) { 0x46 } else { 0x50 });
        bbp_escribir(m, 83, if bajo { 0x8a } else { 0x9a });
    }

    fn radio_sintetizador(&mut self, i: usize, p1: i8) {
        let [n, rr, k] = c::RF3XXX[i];
        let m = &mut *self.m;
        rf_escribir(m, 8, n);
        rf_escribir(m, 9, k);
        rf_cambiar(m, 11, 0x03, rr & 0x03);
        rf_cambiar(m, 49, 0x3f, p1.clamp(0, TOPE_2G) as u8);
    }

    fn radio_3290(&mut self, i: usize, s: &Sintonia, p1: i8) {
        self.radio_sintetizador(i, p1);
        self.ajustar_frecuencia();
        let m = &mut *self.m;
        bbp_escribir(m, 68, if s.centro == 6 { 0x0c } else { 0x0b });
        let v = match s.centro {
            1..=6 => 0x0f,
            7..=11 => 0x0e,
            _ => 0x0d,
        };
        bbp_escribir(m, 59, v);
    }

    fn radio_53xx(&mut self, i: usize, s: &Sintonia, p1: i8, p2: i8) {
        let (rt, rev) = (self.rt, self.rev);
        let bluetooth = self.ee.convive_con_bluetooth();
        self.radio_sintetizador(i, p1);
        let m = &mut *self.m;
        let mut v = rf_leer(m, 1);
        if rt == RT5392 {
            rf_cambiar(m, 50, 0x3f, p2.clamp(0, TOPE_2G) as u8);
            v |= 0x10 | 0x20;
        }
        rf_escribir(m, 1, v | 0x01 | 0x02 | 0x04 | 0x08);
        self.ajustar_frecuencia();
        // Ajustes por canal (1 a 14) de RFCSR 55 y 59.
        let n = usize::from(s.centro.saturating_sub(1)).min(13);
        let m = &mut *self.m;
        let nuevo = rt == RT5390 && rev >= 0x0502;
        let (r55, r59): (Option<[u8; 14]>, [u8; 14]) = match (bluetooth, nuevo) {
            (true, true) => (
                Some([0x83, 0x83, 0x83, 0x73, 0x73, 0x63, 0x53, 0x53, 0x53, 0x43, 0x43, 0x43, 0x43, 0x43]),
                [0x0e, 0x0e, 0x0e, 0x0e, 0x0e, 0x0b, 0x0a, 0x09, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07],
            ),
            (true, false) => (None, [0x8b, 0x8b, 0x8b, 0x8b, 0x8b, 0x8b, 0x8b, 0x8a, 0x89, 0x88, 0x88, 0x86, 0x85, 0x84]),
            (false, true) => (
                Some([0x23, 0x23, 0x23, 0x23, 0x13, 0x13, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03]),
                [0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x06, 0x05, 0x04, 0x04],
            ),
            (false, false) => (None, [0x8f, 0x8f, 0x8f, 0x8f, 0x8f, 0x8f, 0x8f, 0x8d, 0x8a, 0x88, 0x88, 0x87, 0x87, 0x86]),
        };
        // El RF3070 (RT3xxx) no lleva estos ajustes.
        if matches!(rt, RT5390 | RT5392) {
            if let Some(t) = r55 {
                rf_escribir(m, 55, t[n]);
            }
            rf_escribir(m, 59, r59[n]);
        }
    }

    fn radio_5592(&mut self, i: usize, s: &Sintonia, p1: i8, p2: i8) {
        let cristal40 = self.m.leer(r::MAC_DEBUG_INDEX) & r::MAC_DEBUG_INDEX_XTAL != 0;
        let [n, k, modulo, rr] = if cristal40 { c::RF5592_40[i] } else { c::RF5592_20[i] };
        let (rx, tx) = (self.rx, self.tx);
        let ch = s.centro;
        let bajo = ch <= 14;
        let m = &mut *self.m;
        m.cambiar(r::LDO_CFG0, 0x1c00_0000, if !bajo || s.ancho40 { 5 << 26 } else { 0 });
        let resto = modulo.wrapping_sub(8) as u8;
        rf_escribir(m, 8, n as u8);
        rf_cambiar(m, 9, 0x0f | 0x10 | 0x80, (k as u8 & 0x0f) | ((n & 0x100) >> 4) as u8 | (resto & 4) << 5);
        rf_cambiar(m, 11, 0x03 | 0xc0, (rr.wrapping_sub(1) as u8 & 0x03) | (resto & 3) << 6);
        let tope = if bajo {
            rf_tabla(m, &[
                (10, 0x90), (11, 0x4a), (12, 0x52), (13, 0x42), (22, 0x40), (24, 0x4a), (25, 0x80), (27, 0x42), (36, 0x80), (37, 0x08),
                (38, 0x89), (39, 0x1b), (40, 0x0d), (41, 0x9b), (42, 0xd5), (43, 0x72), (44, 0x0e), (45, 0xa2), (46, 0x6b), (48, 0x10),
                (51, 0x3e), (52, 0x48), (54, 0x38), (56, 0xa1), (57, 0x00), (58, 0x39), (60, 0x45), (61, 0x91), (62, 0x39),
            ]);
            let v = if ch <= 10 { 0x07 } else { 0x06 };
            rf_tabla(m, &[(23, v), (59, v), (55, 0x43)]);
            TOPE_2G
        } else {
            rf_tabla(m, &[
                (10, 0x97), (11, 0x40), (25, 0xbf), (27, 0x42), (36, 0x00), (37, 0x04), (38, 0x85), (40, 0x42), (41, 0xbb), (42, 0xd7),
                (45, 0x41), (48, 0x00), (57, 0x77), (60, 0x05), (61, 0x01),
            ]);
            if (36..=64).contains(&ch) {
                let (v55, v56) = if ch <= 50 { (0x06, 0xd3) } else { (0x04, 0xbb) };
                rf_tabla(m, &[
                    (12, 0x2e), (13, 0x22), (22, 0x60), (23, 0x7f), (24, if ch <= 50 { 0x09 } else { 0x07 }), (39, 0x1c), (43, 0x5b),
                    (44, 0x40), (46, 0x00), (51, 0xfe), (52, 0x0c), (54, 0xf8), (55, v55), (56, v56), (58, 0x15), (59, 0x7f), (62, 0x15),
                ]);
            } else {
                let (v23, v24) = if ch <= 153 { (0x3c, 0x06) } else { (0x38, 0x05) };
                let (v39, v43, v44, v46) = if ch <= 138 { (0x1a, 0x3b, 0x20, 0x18) } else { (0x18, 0x1b, 0x10, 0x08) };
                rf_tabla(m, &[
                    (12, 0x0e), (13, 0x42), (22, 0x40), (23, v23), (24, v24), (39, v39), (43, v43), (44, v44), (46, v46),
                    (51, if ch <= 124 { 0xfc } else { 0xec }), (52, 0x06), (54, 0xeb), (55, if ch <= 138 { 0x01 } else { 0x00 }),
                    (56, if ch <= 128 { 0xbb } else { 0xab }), (58, if ch <= 116 { 0x1d } else { 0x15 }),
                    (59, if ch <= 138 { 0x3f } else { 0x7c }), (62, if ch <= 116 { 0x1d } else { 0x15 }),
                ]);
            }
            TOPE_5G
        };
        for (registro, p) in [(49, p1), (50, p2)] {
            rf_cambiar(m, registro, 0x3f, p.clamp(0, tope) as u8);
        }
        let apagar = u8::from(tx >= 1) << 3 | u8::from(tx == 2) << 5 | u8::from(rx >= 1) << 2 | u8::from(rx == 2) << 4;
        rf_cambiar(m, 1, 0xfc, 0x01 | 0x02 | apagar);
        rf_escribir(m, 6, 0xe4);
        rf_escribir(m, 30, if s.ancho40 { 0x16 } else { 0x10 });
        rf_escribir(m, 31, 0x80);
        rf_escribir(m, 32, 0x80);
        self.ajustar_frecuencia();
        rf_cambiar(&mut *self.m, 3, 0, 0x80);
        let lna = self.lna(s);
        let m = &mut *self.m;
        for reg in [62, 63, 64] {
            bbp_escribir(m, reg, 0x37u8.wrapping_sub(lna));
        }
        for (reg, v2, v5) in [(79, 0x1c, 0x18), (80, 0x0e, 0x08), (81, 0x3a, 0x38), (82, 0x62, 0x92)] {
            bbp_escribir(m, reg, if bajo { v2 } else { v5 });
        }
        for (reg, v2, v5) in [(128, 0xe0, 0xf0), (129, 0x1f, 0x1e), (130, 0x38, 0x28), (131, 0x32, 0x20), (133, 0x28, 0x7f), (124, 0x19, 0x7f)] {
            glrt(m, reg, if bajo { v2 } else { v5 });
        }
    }

    /// Escribe el registro 66 del BBP en cada cadena de recepción.
    fn bbp66_por_cadena(&mut self, valor: u8) {
        let rx = self.rx;
        let m = &mut *self.m;
        for cadena in 0..rx.min(3) {
            bbp_cambiar(m, 27, 0x60, cadena << 5);
            bbp_escribir(m, 66, valor);
        }
    }

    /// Las calibraciones IQ de fábrica del 5592.
    fn calibrar_iq(&mut self, canal: u16) {
        // Bytes de la EEPROM: (ganancia y fase de TX0, ganancia y fase de TX1).
        let (tx0, tx1) = match canal {
            0..=14 => (Some(0x130), Some(0x133)),
            36..=64 => (Some(0x144), Some(0x14a)),
            100..=138 => (Some(0x146), Some(0x14c)),
            140..=165 => (Some(0x148), Some(0x14e)),
            _ => (None, None),
        };
        let de = |b: Option<usize>, mas: usize| b.map_or(0, |b| self.ee.en_byte(b + mas));
        let sin_ff = |v: u8| if v == 0xff { 0 } else { v };
        let valores = [
            (0x2c, de(tx0, 0)),
            (0x2d, de(tx0, 1)),
            (0x4a, de(tx1, 0)),
            (0x4b, de(tx1, 1)),
            (0x04, sin_ff(self.ee.en_byte(0x13c))),
            (0x03, sin_ff(self.ee.en_byte(0x13d))),
        ];
        let m = &mut *self.m;
        for (indice, v) in valores {
            bbp_escribir(m, 158, indice);
            bbp_escribir(m, 159, v);
        }
    }

    fn pines_de_envio(&mut self, canal: u16) -> u32 {
        let bajo = canal <= 14;
        let mut v = 1 << 16 | 1 << 18;
        for cadena in 0..self.tx.min(3) {
            // PA_PE de la banda A y de la G de cada cadena.
            let (a, g) = [(0, 1), (2, 3), (24, 25)][usize::from(cadena)];
            v |= u32::from(!bajo) << a;
            v |= u32::from(bajo || (cadena == 0 && self.ee.convive_con_bluetooth())) << g;
        }
        for cadena in 0..self.rx.min(3) {
            let (a, g) = [(8, 9), (10, 11), (28, 29)][usize::from(cadena)];
            v |= 1 << a | 1 << g;
        }
        v
    }

    fn antenas(&mut self, canal: u16) {
        let (rt, rx, tx) = (self.rt, self.rx, self.tx);
        let bluetooth = rt == RT3572 && self.ee.convive_con_bluetooth();
        let diversidad = self.ee.diversidad();
        let usb = self.m.es_usb();
        if bluetooth {
            let m = &mut *self.m;
            if canal > 14 {
                m.poner(r::GPIO_SWITCH, 3);
            } else {
                m.quitar(r::GPIO_SWITCH, 3);
            }
        }
        let m = &mut *self.m;
        let mut r1 = bbp_leer(m, 1) & !0x18;
        let mut r3 = bbp_leer(m, 3) & !0x18;
        r1 |= match tx {
            1 => 0,
            2 if bluetooth => 1 << 3,
            _ => 2 << 3,
        };
        // La antena de las tarjetas con diversidad conmutada: `b` es la segunda.
        let mut elegir = None;
        match rx {
            1 => {
                if matches!(rt, RT3070 | RT3090 | RT3390) && diversidad != 0 {
                    elegir = Some(diversidad == 3);
                }
            }
            2 if bluetooth => {
                r3 = r3 & !0x03 | 1 | u8::from(canal > 14) << 3;
                elegir = Some(true);
            }
            2 => r3 |= 1 << 3,
            _ => r3 |= 2 << 3,
        }
        if let Some(b) = elegir {
            if usb {
                let _ = mcu(m, r::MCU_ANT_SELECT, 0xff, u8::from(!b), 0);
            } else {
                m.cambiar(r::E2PROM_CSR, r::E2PROM_CLOCK, u32::from(!b));
            }
            // GPIO 3 como salida.
            m.cambiar(r::GPIO_CTRL, 0x0800 | 0x08, u32::from(b) << 3);
        }
        bbp_escribir(m, 3, r3);
        bbp_escribir(m, 1, r1);
        if rt == RT3593 {
            bbp_escribir(m, 86, if rx == 1 { 0 } else { 0x46 });
        }
    }

    /// La potencia de cada tasa según la EEPROM, el ancho, la temperatura y la
    /// regla del país.
    fn potencia_por_tasa(&mut self, s: &Sintonia) {
        let es_5g = s.centro > 14;
        let mut delta: i32 = 0;
        // Compensación de 40 MHz.
        let d = self.ee.palabra(eeprom::DELTA_POTENCIA);
        if s.ancho40 && d != 0xffff && self.rt != RT3593 {
            let campo = if es_5g { d >> 8 } else { d };
            if campo & 0x80 != 0 {
                let v = i32::from(campo & 0x3f);
                delta += if campo & 0x40 != 0 { v } else { -v };
            }
        }
        // Compensación por temperatura con el medidor del BBP 49.
        if self.ee.alc_externo() && matches!(self.rt, RT2860 | RT2872 | RT3070 | RT3071 | RT3090 | RT3572) {
            let (f, paso) = self.ee.fronteras_tssi(es_5g);
            if f[4] != 0xff && paso != 0xff {
                let ahora = bbp_leer(&mut *self.m, 49);
                let mut i = (0..4).find(|&i| ahora > f[i]).unwrap_or(4);
                if i == 4 {
                    i = (5..=8).rev().find(|&i| ahora < f[i]).unwrap_or(4);
                }
                delta += (i as i32 - 4) * i32::from(paso);
            }
        }
        let tope = self.ee.eirp(es_5g);
        // Las cadenas se suman en el aire: a cada una le toca menos (3 dB con
        // dos, 4,5 redondeados a 5 con tres).
        let region = i32::from(s.region) - match self.tx {
            0 | 1 => 0,
            2 => 3,
            _ => 5,
        };
        let base = self.ee.potencia_por_tasa();
        let criterio = i32::from(self.ee.palabra(base + 1) & 0xf);
        if tope.is_none() {
            // Sin tope declarado: lo que la regla baja del máximo anunciado.
            delta += region.min(i32::from(POTENCIA_MAXIMA)) - i32::from(POTENCIA_MAXIMA);
        }
        // El BBP baja todo en pasos de 6 dB.
        let control = if delta <= -12 {
            delta += 12;
            2
        } else if delta <= -6 {
            delta += 6;
            1
        } else {
            0
        };
        // Lo que queda de un valor de fábrica; `cck`: 802.11b radia 4 dB más.
        let recortar = |fabrica: u16, cck: bool| -> u32 {
            let fabrica = i32::from(fabrica & 0xf);
            let sobra = tope.map_or(0, |t| (i32::from(t) + fabrica - criterio + if cck { 4 } else { 0 } + delta - region).max(0));
            (fabrica + delta - sobra).clamp(0, 0xc) as u32
        };
        if self.rt == RT3593 {
            // La tabla de 5 GHz y la de 40 MHz van a continuación.
            let desde = base + if es_5g { 16 } else { 0 } + if s.ancho40 { 8 } else { 0 };
            let mut registros = [0u32; REGISTROS_3593.len()];
            for &(palabra, tasa, destinos) in TASAS_3593 {
                let v = recortar(self.ee.palabra(desde + palabra) >> (4 * tasa), palabra == 0 && tasa < 2);
                for &(registro, medios) in destinos {
                    for k in 0..8 {
                        if medios & 1 << k != 0
                            && let Some(x) = registros.get_mut(registro)
                        {
                            *x |= v << (4 * k);
                        }
                    }
                }
            }
            let m = &mut *self.m;
            bbp_cambiar(m, 1, 0x03, control);
            for (registro, v) in REGISTROS_3593.into_iter().zip(registros) {
                m.escribir(registro, v);
            }
            return;
        }
        let mut palabras = [0u16; 9];
        for (i, p) in palabras.iter_mut().enumerate() {
            *p = self.ee.palabra(base + i);
        }
        let m = &mut *self.m;
        bbp_cambiar(m, 1, 0x03, control);
        for i in (0..9).step_by(2) {
            let registro = r::TX_PWR_CFG_0 + 2 * i as u32;
            let mut v = m.leer(registro);
            for k in 0..8 {
                let Some(p) = palabras.get(i + k / 4) else { break };
                // En el primer grupo las cuatro primeras son 802.11b.
                let nueva = recortar(p >> (4 * (k % 4)), i == 0 && k < 4);
                v = v & !(0xf << (4 * k)) | nueva << (4 * k);
            }
            m.escribir(registro, v);
        }
    }

    pub fn sintonizar(&mut self, s: &Sintonia) -> Result<(), Fallo> {
        let Some(i) = indice(s.centro) else {
            return Err(Fallo::no_soportado(&format!("el canal {} en este chip Ralink", s.centro)));
        };
        if s.centro > 14 && !self.dos_bandas() {
            return Err(Fallo::no_soportado("5 GHz en esta radio"));
        }
        let (p1, p2) = self.ee.potencia(s.centro);
        match self.rf {
            RF2020 | RF3020 | RF3021 | RF3022 | RF3320 => self.radio_3xxx(i, s, p1, p2),
            RF3052 => self.radio_3052(i, s, p1, p2),
            RF3053 => self.radio_3053(i, s, p1, p2),
            RF3290 => self.radio_3290(i, s, p1),
            RF3070 | RF5360 | RF5362 | RF5370 | RF5372 | RF5390 | RF5392 => self.radio_53xx(i, s, p1, p2),
            RF5592 => self.radio_5592(i, s, p1, p2),
            _ => self.radio_2xxx(i, s, p1, p2),
        }
        if matches!(self.rf, RF3070 | RF3290 | RF5360 | RF5362 | RF5370 | RF5372 | RF5390 | RF5392) {
            let m = &mut *self.m;
            rf_cambiar(m, 30, 0x06, if s.ancho40 { 0x06 } else { 0 });
            rf_cambiar(m, 3, 0, 0x80);
        }
        let (rt, lna, bajo) = (self.rt, self.lna(s), s.centro <= 14);
        let (lna_2g, lna_5g) = (self.ee.lna_externo_2g(), self.ee.lna_externo_5g());
        if rt == RT3593 {
            self.bandas_3593(s, lna);
        } else {
            let m = &mut *self.m;
            for reg in [62, 63, 64] {
                bbp_escribir(m, reg, 0x37u8.wrapping_sub(lna));
            }
            bbp_escribir(m, 86, 0);
            if bajo {
                if !matches!(rt, RT5390 | RT5392) {
                    bbp_escribir(m, 82, if lna_2g { 0x62 } else { 0x84 });
                    bbp_escribir(m, 75, if lna_2g { 0x46 } else { 0x50 });
                }
            } else {
                bbp_escribir(m, 82, if rt == RT3572 { 0x94 } else { 0xf2 });
                bbp_escribir(m, 75, if lna_5g { 0x46 } else { 0x50 });
            }
        }
        let m = &mut *self.m;
        // HT40−, banda A y banda BG.
        m.cambiar(r::TX_BAND_CFG, 0x7, u32::from(s.debajo) | if bajo { 4 } else { 2 });
        if rt == RT3572 {
            rf_escribir(m, 8, 0);
        }
        let pines = self.pines_de_envio(s.centro);
        self.m.escribir(r::TX_PIN_CFG, pines);
        let lna16 = u16::from(lna);
        if rt == RT3572 {
            rf_escribir(&mut *self.m, 8, 0x80);
            let agc = if bajo { 0x1c + 2 * lna16 } else { 0x22 + lna16 * 5 / 3 };
            self.bbp66_por_cadena(agc.min(0xff) as u8);
        }
        if rt == RT3593 {
            if self.m.es_pcie() {
                // GPIO 8 elige la banda y GPIO 4 enciende los amplificadores.
                self.m.cambiar(r::GPIO_CTRL, 1 << 24 | 1 << 16 | 1 << 12 | 1 << 4, u32::from(bajo) << 16 | 1 << 4);
            }
            let agc = if bajo { 0x1c + 2 * lna16 } else { 0x22 + lna16 * 5 / 3 };
            self.bbp66_por_cadena(agc.min(0xff) as u8);
            espera::pausa_us(1000);
        }
        if rt == RT5592 {
            glrt(&mut *self.m, 141, if s.ancho40 { 0x10 } else { 0x1a });
            let agc = if bajo { 0x1c } else { 0x24 } + 2 * lna16;
            self.bbp66_por_cadena(agc.min(0xff) as u8);
            self.calibrar_iq(s.centro);
        }
        let rev = self.rev;
        let m = &mut *self.m;
        bbp_cambiar(m, 4, 0x18, if s.ancho40 { 0x10 } else { 0 });
        bbp_cambiar(m, 3, 0x20, if s.debajo { 0x20 } else { 0 });
        if rt == RT2860 && rev == 0x0100 {
            let v: &[(u8, u8)] = if s.ancho40 { &[(69, 0x1a), (70, 0x0a), (73, 0x16)] } else { &[(69, 0x16), (70, 0x08), (73, 0x11)] };
            bbp_tabla(m, v);
        }
        espera::pausa_us(1000);
        // Leer los contadores de ocupación los pone a cero.
        m.leer(r::CH_IDLE_STA);
        m.leer(r::CH_BUSY_STA);
        m.leer(r::CH_BUSY_STA_SEC);
        self.antenas(s.centro);
        self.potencia_por_tasa(s);
        self.ajustar_agc(s, None);
        Ok(())
    }

    /// El control de ganancia: el de partida del canal, subido si la señal de la
    /// red (`rssi`) es fuerte.
    pub fn ajustar_agc(&mut self, s: &Sintonia, rssi: Option<i8>) {
        let (rt, rev) = (self.rt, self.rev);
        if rssi.is_some() && rt == RT2860 && rev == 0x0100 {
            return;
        }
        let lna = u16::from(self.lna(s));
        let bajo = s.centro <= 14;
        let mut vgc = if bajo {
            if matches!(rt, RT2860 | RT2872) { 0x2e + lna } else { 0x1c + 2 * lna }
        } else if rt == RT5592 {
            0x24 + 2 * lna
        } else if rt == RT3593 {
            0x20 + lna * 5 / 3
        } else {
            (if s.ancho40 { 0x3a } else { 0x32 }) + lna * 5 / 3
        };
        if let Some(rssi) = rssi {
            vgc += match rt {
                RT3572 | RT3593 if rssi > -65 => {
                    if bajo { 0x20 } else { 0x10 }
                }
                RT5592 if rssi > -65 => 0x20,
                RT3572 | RT3593 | RT5592 => 0,
                _ if rssi > -80 => 0x10,
                _ => 0,
            };
        }
        let vgc = vgc.min(0xff) as u8;
        if matches!(rt, RT3572 | RT3593) {
            self.bbp66_por_cadena(vgc);
        } else if rt == RT5592 {
            bbp_escribir(&mut *self.m, 83, if rssi.is_some_and(|v| v > -65) { 0x4a } else { 0x7a });
            self.bbp66_por_cadena(vgc);
        } else {
            bbp_escribir(&mut *self.m, 66, vgc);
        }
    }

    /// El oscilador se descorre con la temperatura: se vuelve a calibrar de
    /// tanto en tanto.
    pub fn calibrar_vco(&mut self, s: &Sintonia) {
        if self.es_rf2xxx() {
            return;
        }
        self.m.cambiar(r::TX_PIN_CFG, !PA_APAGADOS, 0);
        let m = &mut *self.m;
        match self.rf {
            RF2020 | RF3020 | RF3021 | RF3022 | RF3320 | RF3052 => rf_cambiar(m, 7, 0, 0x01),
            _ => {
                rf_cambiar(m, 3, 0, 0x80);
                espera::pausa_us(1000);
            }
        }
        let pines = self.pines_de_envio(s.centro);
        self.m.escribir(r::TX_PIN_CFG, pines);
    }
}
