//! Las correcciones de la parte OFDM que la capa G pide tras encenderse:
//! tablas del ecualizador y del control de ganancia, umbrales de portadora y lo
//! propio de cada placa.

use crate::d11::D11;
use crate::sprom::placa_con;

use super::tablas;
use super::{CRS0, FABRICANTE_BROADCOM, FisicaG, PLACA_BU4306};

// Tablas OFDM: el número de tabla en los bits altos y la posición en los bajos.
const AGC1: u16 = 0x00 << 10;
pub(super) const GANANCIA: u16 = 0x01 << 10;
const AGC3: u16 = 0x02 << 10;
const WRSSI: u16 = 0x04 << 10;
const ESCALA_RUIDO: u16 = 0x05 << 10;
const AGC2: u16 = 0x06 << 10;
const ROTOR: u16 = 0x08 << 10;
const ADELANTO: u16 = 0x09 << 10;
const DAC: u16 = 0x0C << 10;
const ENVIO_RECEPCION: u16 = 0x0F << 10;
const RSSI: u16 = 0x10 << 10;
const PILOTOS: u16 = (0x11 << 10) | 4;
const AGC1_1: u16 = 0x13 << 10;
pub(super) const GANANCIA_1: u16 = 0x14 << 10;
const SIGMA: u16 = 0x14 << 10;
const AGC3_1: u16 = 0x15 << 10;
const WRSSI_1: u16 = (0x15 << 10) | 4;
const FRECUENCIA: u16 = 0x16 << 10;
/// Tabla propia de la G: la original de transmisión y recepción.
const ORIGEN_TR: u16 = (0x2E << 10) | 0x298;

impl FisicaG {
    pub(super) fn ajustes(&mut self, d: &D11) {
        if self.rev == 1 {
            self.umbrales_de_portadora(d);
            d.fis_ms(CRS0, !0x03C0, 0xD000);
            d.pon_fis(0x042C, 0x005A);
            d.pon_fis(0x04A7, 0x0026);
            for (i, v) in tablas::FRECUENCIA_FINA.into_iter().enumerate() {
                self.tabla_ofdm(d, FRECUENCIA, i as u16, v);
            }
            self.tabla_de_ruido(d);
            for (i, v) in tablas::ROTOR.into_iter().enumerate() {
                self.tabla_ofdm_32(d, ROTOR, i as u16, v);
            }
            self.escala_de_ruido(d);
            for (i, v) in tablas::RETARDO.into_iter().enumerate() {
                self.tabla_ofdm_32(d, ADELANTO, i as u16, v);
            }
            self.desplazamiento_wrssi(d);
            self.control_de_ganancia(d);
        } else {
            self.tabla_g(d, ORIGEN_TR, 0x7654);
            self.umbrales_de_portadora(d);
            for i in 0..64 {
                self.tabla_ofdm(d, RSSI, i, i);
            }
            self.tabla_de_ruido(d);
            self.escala_de_ruido(d);
            for (i, v) in tablas::SIGMA_2.into_iter().enumerate() {
                self.tabla_ofdm(d, SIGMA, i as u16, v);
            }
            self.desplazamiento_wrssi(d);
            self.control_de_ganancia(d);
            if d.fis(0x0400) & 0x00FF > 2 {
                d.pon_fis(0x0403, 0x1000);
            } else {
                self.tabla_ofdm(d, DAC, 3, 0x1044);
                self.tabla_ofdm(d, DAC, 4, 0x7201);
                self.tabla_ofdm(d, DAC, 6, 0x0040);
            }
            self.tabla_ofdm(d, ENVIO_RECEPCION, 2, 15);
            self.tabla_ofdm(d, ENVIO_RECEPCION, 3, 20);
        }
        self.de_la_placa(d);
        self.tabla_ofdm(d, PILOTOS, 0, 0);
        self.tabla_ofdm(d, PILOTOS, 1, 0);
    }

    fn umbrales_de_portadora(&mut self, d: &D11) {
        match self.rev {
            1 => d.pon_fis(0x0406, 0x4F19),
            2 => {
                d.pon_fis(0x04C0, 0x1861);
                d.pon_fis(0x04C1, 0x0271);
                d.fis_o(0x042B, 0x0800);
            }
            _ => {
                d.pon_fis(0x04C0, 0x0098);
                d.pon_fis(0x04C1, 0x0070);
                d.pon_fis(0x04C9, 0x0080);
                d.fis_o(0x042B, 0x0800);
            }
        }
    }

    fn tabla_de_ruido(&mut self, d: &D11) {
        let t = if self.rev == 1 { tablas::RUIDO_1 } else { tablas::RUIDO_2 };
        for (i, v) in t.into_iter().enumerate() {
            self.tabla_ofdm(d, AGC2, i as u16, v);
        }
    }

    fn escala_de_ruido(&mut self, d: &D11) {
        let t = if self.rev < 6 {
            tablas::ESCALA_RUIDO_1
        } else if d.fis(super::ENCORE) & 0x0200 != 0 {
            tablas::ESCALA_RUIDO_3
        } else {
            tablas::ESCALA_RUIDO_2
        };
        for (i, v) in t.into_iter().enumerate() {
            self.tabla_ofdm(d, ESCALA_RUIDO, i as u16, v);
        }
    }

    fn desplazamiento_wrssi(&mut self, d: &D11) {
        let (tabla, cuantas, valor) = if self.rev == 1 { (WRSSI_1, 16, 0x0020) } else { (WRSSI, 32, 0x0820) };
        for i in 0..cuantas {
            self.tabla_ofdm(d, tabla, i, valor);
        }
    }

    fn control_de_ganancia(&mut self, d: &D11) {
        let tabla = if self.rev == 1 { AGC1_1 } else { AGC1 };
        for (i, v) in [254, 13, 19, 25].into_iter().enumerate() {
            self.tabla_ofdm(d, tabla, i as u16, v);
        }
        if self.rev == 1 {
            for (i, v) in [0x2710, 0x9B83, 0x9B83, 0x0F8D].into_iter().enumerate() {
                self.tabla_ofdm(d, AGC2, i as u16, v);
            }
            d.pon_fis(0x0455, 4);
        }
        // (registro, lo que se deja, lo que se pone)
        const ANTES: [(u16, u16, u16); 4] =
            [(0x04A5, 0x00FF, 0x5700), (0x041A, !0x007F, 0x000F), (0x041A, !0x3F80, 0x2B80), (0x048C, 0xF0FF, 0x0300)];
        const GANANCIAS: [(u16, u16, u16); 4] =
            [(0x04A0, !0x000F, 0x0008), (0x04A1, !0x0F00, 0x0600), (0x04A2, !0x0F00, 0x0700), (0x04A0, !0x0F00, 0x0100)];
        const DESPUES: [(u16, u16, u16); 9] = [
            (0x0488, !0x00FF, 0x001C),
            (0x0488, !0x3F00, 0x0200),
            (0x0496, !0x00FF, 0x001C),
            (0x0489, !0x00FF, 0x0020),
            (0x0489, !0x3F00, 0x0200),
            (0x0482, !0x00FF, 0x002E),
            (0x0496, 0x00FF, 0x1A00),
            (0x0481, !0x00FF, 0x0028),
            (0x0481, 0x00FF, 0x2C00),
        ];
        for (reg, deja, pone) in ANTES {
            d.fis_ms(reg, deja, pone);
        }
        d.rad_o(0x007A, 0x0008);
        for (reg, deja, pone) in GANANCIAS {
            d.fis_ms(reg, deja, pone);
        }
        if self.rev == 1 {
            d.fis_ms(0x04A2, !0x000F, 0x0007);
        }
        for (reg, deja, pone) in DESPUES {
            d.fis_ms(reg, deja, pone);
        }
        if self.rev == 1 {
            d.pon_fis(0x0430, 0x092B);
            d.fis_ms(0x041B, !0x001E, 0x0002);
        } else {
            d.fis_y(0x041B, !0x001E);
            d.pon_fis(0x041F, 0x287A);
            d.fis_ms(0x0420, !0x000F, 0x0004);
            if self.rev >= 6 {
                d.pon_fis(0x0422, 0x287A);
                d.fis_ms(0x0420, 0x0FFF, 0x3000);
            }
        }
        d.fis_ms(0x04A8, 0x8080, 0x7874);
        d.pon_fis(0x048E, 0x1C00);
        let tercera = if self.rev == 1 {
            d.fis_ms(0x04AB, !0x0F00, 0x0600);
            d.pon_fis(0x048B, 0x005E);
            d.fis_ms(0x048C, !0x00FF, 0x001E);
            d.pon_fis(0x048D, 0x0002);
            AGC3_1
        } else {
            AGC3
        };
        for (i, v) in [0, 7, 16, 28].into_iter().enumerate() {
            self.tabla_ofdm(d, tercera, i as u16, v);
        }
        if self.rev >= 6 {
            d.fis_y(0x0426, !0x0003);
            d.fis_y(0x0426, !0x1000);
        }
        let _ = d.fis(0x0400);
    }

    fn de_la_placa(&mut self, d: &D11) {
        let excepcion = self.placa.fabricante == FABRICANTE_BROADCOM
            && self.placa.modelo == PLACA_BU4306
            && self.placa.revision == 0x17;
        if !excepcion {
            let tabla = if self.rev < 2 { GANANCIA_1 } else { GANANCIA };
            self.tabla_ofdm(d, tabla, 1, 0x0002);
            self.tabla_ofdm(d, tabla, 2, 0x0001);
            if self.rev >= 7 && self.con(placa_con::LNA_EXTERNO) {
                d.fis_y(0x0811, 0xF7FF);
                for (en, v) in [(0x20, 1), (0x21, 1), (0x22, 1), (0x23, 0), (0x00, 0), (0x03, 2)] {
                    self.tabla_ofdm(d, GANANCIA, en, v);
                }
            }
        }
        if self.con(placa_con::MODULO_FRONTAL) {
            d.pon_fis(super::GTABCTL, 0x3120);
            d.pon_fis(super::GTABDATA, 0xC480);
        }
    }
}
