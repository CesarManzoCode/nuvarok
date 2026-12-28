//! La calibración del indicador de señal en banda estrecha, del que salen el
//! umbral de portadora y la potencia recibida de las tramas CCK.

use controlador::{Fallo, espera};

use crate::d11::{CANAL_EXT, D11, FISICA_0};
use crate::sprom::placa_con;

use super::ajustes::{GANANCIA, GANANCIA_1};
use super::{CLASSCTL, CRS0, FisicaG, GTABCTL, GTABDATA, LO_CTL, PHY_RADIO};

pub(super) struct Senales {
    nrssi: Option<[i32; 2]>,
    pendiente: i32,
    /// Corrige cada lectura de 6 bits.
    pub tabla: [u8; 64],
}

impl Senales {
    pub fn nuevas() -> Senales {
        let mut tabla = [0u8; 64];
        for (i, v) in tabla.iter_mut().enumerate() {
            *v = i as u8;
        }
        Senales { nrssi: None, pendiente: 0, tabla }
    }

    pub fn medidas(&self) -> bool {
        self.nrssi.is_some()
    }
}

/// Los 6 bits con signo del indicador, en los bits 8 a 13.
fn lectura(d: &D11) -> i32 {
    let v = i32::from((d.fis(0x047F) >> 8) & 0x003F);
    if v >= 0x20 { v - 0x40 } else { v }
}

fn leer_tabla_del_chip(d: &D11, i: u16) -> i16 {
    d.pon_fis(GTABCTL, i);
    d.fis(GTABDATA) as i16
}

impl FisicaG {
    /// Fija las tres primeras posiciones y un tramo de la tabla de ganancias y
    /// sus topes.
    fn ganancias_fijas(&mut self, d: &D11, primera: u16, segunda: u16, tercera: u16) {
        let (tabla, desde) = if self.rev <= 1 { (GANANCIA_1, 0x10) } else { (GANANCIA, 0x08) };
        for i in 0..4 {
            self.tabla_ofdm(d, tabla, i, primera);
        }
        for i in desde..desde + 0x10 {
            self.tabla_ofdm(d, tabla, i, segunda);
        }
        let v = (tercera << 14) | (tercera << 6);
        for reg in [0x04A0, 0x04A1, 0x04A2] {
            d.fis_ms(reg, 0xBFBF, v);
        }
        self.trama_de_prueba(d);
    }

    fn ganancias_originales(&mut self, d: &D11) {
        let (tabla, desde) = if self.rev <= 1 { (GANANCIA_1, 0x10) } else { (GANANCIA, 0x08) };
        for i in 0..4u16 {
            let v = (i & 0xFFFC) | ((i & 1) << 1) | ((i & 2) >> 1);
            self.tabla_ofdm(d, tabla, i, v);
        }
        for i in desde..desde + 0x10 {
            self.tabla_ofdm(d, tabla, i, i - desde);
        }
        d.fis_ms(0x04A0, 0xBFBF, 0x4040);
        d.fis_ms(0x04A1, 0xBFBF, 0x4040);
        d.fis_ms(0x04A2, 0xBFBF, 0x4000);
        self.trama_de_prueba(d);
    }

    /// Resta `valor` a la tabla que guarda el chip.
    pub(super) fn correr_tabla_de_senal(&self, d: &D11, valor: i16) {
        for i in 0..64 {
            let v = leer_tabla_del_chip(d, i).wrapping_sub(valor).clamp(-32, 31);
            d.pon_fis(GTABCTL, i);
            d.pon_fis(GTABDATA, v as u16);
        }
    }

    fn corregir_tabla(&mut self) {
        let Some([n0, _]) = self.senales.nrssi else { return };
        let delta = 0x1F - n0;
        for (i, v) in self.senales.tabla.iter_mut().enumerate() {
            let t = (i as i32 - delta).saturating_mul(self.senales.pendiente) / 0x10000 + 0x3A;
            *v = t.clamp(0, 0x3F) as u8;
        }
    }

    /// El umbral con que la capa física da el canal por ocupado.
    pub(super) fn umbral_de_senal(&mut self, d: &D11) {
        if !self.gmode || !self.con(placa_con::RSSI) {
            let mut t = i32::from(leer_tabla_del_chip(d, 0x20));
            if t >= 0x20 {
                t -= 0x40;
            }
            d.fis_ms(0x048A, 0xF000, if t < 3 { 0x09EB } else { 0x0AED });
            return;
        }
        let Some([n0, n1]) = self.senales.nrssi else { return };
        let punto = |k: i32| {
            let mut v = k * (n1 - n0) + (n0 << 6);
            v += if v < 32 { 31 } else { 32 };
            (v >> 6).clamp(-31, 31)
        };
        let (a, b) = (punto(0x0E), punto(0x11));
        let v = (d.fis(0x048A) & 0xF000) | (b as u16 & 0x3F) | ((a as u16 & 0x3F) << 6);
        d.pon_fis(0x048A, v);
    }

    /// Ajusta el desplazamiento del conversor para que la lectura quede dentro
    /// de su escala (radio de revisión 8).
    fn desplazamiento_de_senal(&mut self, d: &D11) {
        let cuales: [u16; 10] = [0x0001, 0x0811, 0x0812, 0x0814, 0x0815, 0x005A, 0x0059, 0x0058, 0x000A, 0x0003];
        let mut guardado = [0u16; 10];
        for (s, r) in guardado.iter_mut().zip(cuales) {
            *s = d.fis(r);
        }
        let (r7a, r43) = (d.rad(0x007A), d.rad(0x0043));
        d.fis_y(CRS0, 0x7FFF);
        d.fis_ms(0x0001, 0x3FFF, 0x4000);
        d.fis_o(0x0811, 0x000C);
        d.fis_ms(0x0812, 0xFFF3, 0x0004);
        d.fis_y(CLASSCTL, !0x0003);
        let altos: [u16; 8] = [0x002E, 0x002F, 0x080F, 0x0810, 0x0801, 0x0060, 0x0014, 0x0478];
        let mut de_altos = [0u16; 8];
        if self.rev >= 6 {
            for (s, r) in de_altos.iter_mut().zip(altos) {
                *s = d.fis(r);
            }
            for r in &altos[..4] {
                d.pon_fis(*r, 0);
            }
            d.fis_o(0x0478, 0x0100);
            d.fis_o(0x0801, 0x0040);
            d.fis_o(0x0060, 0x0040);
            d.fis_o(0x0014, 0x0200);
        }
        d.rad_o(0x007A, 0x0070);
        d.rad_o(0x007A, 0x0080);
        espera::pausa_us(30);

        let mut hallado = None;
        let v = lectura(d);
        let elegido = if v == 31 {
            for i in (4..=7).rev() {
                d.pon_rad(0x007B, i);
                espera::pausa_us(20);
                if lectura(d) < 31 && hallado.is_none() {
                    hallado = Some(i);
                }
            }
            hallado.unwrap_or(4)
        } else {
            d.rad_y(0x007A, 0x007F);
            if self.rev != 1 {
                d.fis_o(0x0814, 0x0001);
                d.fis_y(0x0815, 0xFFFE);
            }
            d.fis_o(0x0811, 0x000C);
            d.fis_o(0x0812, 0x000C);
            d.fis_o(0x0811, 0x0030);
            d.fis_o(0x0812, 0x0030);
            d.pon_fis(0x005A, 0x0480);
            d.pon_fis(0x0059, 0x0810);
            d.pon_fis(0x0058, 0x000D);
            if self.rev == 0 {
                d.pon_fis(0x0003, 0x0122);
            } else {
                d.fis_o(0x000A, 0x2000);
            }
            if self.rev != 1 {
                d.fis_o(0x0814, 0x0004);
                d.fis_y(0x0815, 0xFFFB);
            }
            d.fis_ms(0x0003, 0xFF9F, 0x0040);
            d.rad_o(0x007A, 0x000F);
            self.ganancias_fijas(d, 3, 0, 1);
            d.rad_ms(0x0043, 0x00F0, 0x000F);
            espera::pausa_us(30);
            if lectura(d) == -32 {
                for i in 0..4 {
                    d.pon_rad(0x007B, i);
                    espera::pausa_us(20);
                    if lectura(d) > -31 && hallado.is_none() {
                        hallado = Some(i);
                    }
                }
                hallado.unwrap_or(3)
            } else {
                0
            }
        };
        d.pon_rad(0x007B, elegido);

        if self.rev >= 6 {
            for (s, r) in de_altos.iter().zip(altos).take(4) {
                d.pon_fis(r, *s);
            }
        }
        if self.rev != 1 {
            d.pon_fis(0x0814, guardado[3]);
            d.pon_fis(0x0815, guardado[4]);
        }
        for i in 5..10 {
            d.pon_fis(cuales[i], guardado[i]);
        }
        d.pon_rad(0x0043, r43);
        d.pon_rad(0x007A, r7a);
        d.fis_o(CLASSCTL, 0x0003);
        d.fis_o(CRS0, 0x8000);
        self.ganancias_originales(d);
        if self.rev >= 6 {
            for (s, r) in de_altos.iter().zip(altos).skip(4) {
                d.pon_fis(r, *s);
            }
        }
        d.pon_fis(0x0001, guardado[0]);
        d.pon_fis(0x0812, guardado[2]);
        d.pon_fis(0x0811, guardado[1]);
    }

    /// Mide la lectura en dos puntos conocidos y deduce la pendiente.
    pub(super) fn pendiente_de_senal(&mut self, d: &D11) -> Result<(), Fallo> {
        if self.radio_rev >= 9 {
            return Ok(());
        }
        if self.radio_rev == 8 {
            self.desplazamiento_de_senal(d);
        }
        d.fis_y(CRS0, 0x7FFF);
        d.fis_y(CLASSCTL, 0xFFFC);
        let reg_3e2 = d.r16(PHY_RADIO);
        d.w16(PHY_RADIO, reg_3e2 | 0x8000);
        let radio = [d.rad(0x007A), d.rad(0x0052), d.rad(0x0043)];
        let fisica = [d.fis(0x0015), d.fis(0x005A), d.fis(0x0059), d.fis(0x0058)];
        let (reg_3e6, reg_3f4) = (d.r16(FISICA_0), d.r16(CANAL_EXT));
        let altos: [u16; 8] = [0x002E, 0x002F, 0x080F, LO_CTL, 0x0801, 0x0060, 0x0014, 0x0478];
        let mut de_altos = [0u16; 8];
        if self.rev >= 3 {
            for (s, r) in de_altos.iter_mut().zip(altos) {
                *s = d.fis(r);
            }
            d.pon_fis(0x002E, 0);
            d.pon_fis(LO_CTL, 0);
            match self.rev {
                4 | 6 | 7 => {
                    d.fis_o(0x0478, 0x0100);
                    d.fis_o(0x0801, 0x0040);
                }
                3 | 5 => d.fis_y(0x0801, 0xFFBF),
                _ => {}
            }
            d.fis_o(0x0060, 0x0040);
            d.fis_o(0x0014, 0x0200);
        }
        d.rad_o(0x007A, 0x0070);
        self.ganancias_fijas(d, 0, 8, 0);
        d.rad_y(0x007A, 0x00F7);
        if self.rev >= 2 {
            d.fis_ms(0x0811, 0xFFCF, 0x0030);
            d.fis_ms(0x0812, 0xFFCF, 0x0010);
        }
        d.rad_o(0x007A, 0x0080);
        espera::pausa_us(20);
        let baja = lectura(d);

        d.rad_y(0x007A, 0x007F);
        if self.rev >= 2 {
            d.fis_ms(0x0003, 0xFF9F, 0x0040);
        }
        d.ms16(CANAL_EXT, !0, 0x2000);
        d.rad_o(0x007A, 0x000F);
        d.pon_fis(0x0015, 0xF330);
        if self.rev >= 2 {
            d.fis_ms(0x0812, 0xFFCF, 0x0020);
            d.fis_ms(0x0811, 0xFFCF, 0x0020);
        }
        self.ganancias_fijas(d, 3, 0, 1);
        if self.radio_rev == 8 {
            d.pon_rad(0x0043, 0x001F);
        } else {
            let t = d.rad(0x0052) & 0xFF0F;
            d.pon_rad(0x0052, t | 0x0060);
            let t = d.rad(0x0043) & 0xFFF0;
            d.pon_rad(0x0043, t | 0x0009);
        }
        d.pon_fis(0x005A, 0x0480);
        d.pon_fis(0x0059, 0x0810);
        d.pon_fis(0x0058, 0x000D);
        espera::pausa_us(20);
        let alta = lectura(d);

        self.senales.pendiente = if baja == alta { 0x0001_0000 } else { 0x0040_0000 / (baja - alta) };
        if baja >= -4 {
            self.senales.nrssi = Some([alta, baja]);
        }

        if self.rev >= 3 {
            for (s, r) in de_altos.iter().zip(altos).take(4) {
                d.pon_fis(r, *s);
            }
        }
        if self.rev >= 2 {
            d.fis_y(0x0812, 0xFFCF);
            d.fis_y(0x0811, 0xFFCF);
        }
        d.pon_rad(0x007A, radio[0]);
        d.pon_rad(0x0052, radio[1]);
        d.pon_rad(0x0043, radio[2]);
        d.w16(PHY_RADIO, reg_3e2);
        d.w16(FISICA_0, reg_3e6);
        d.w16(CANAL_EXT, reg_3f4);
        for (r, v) in [0x0015, 0x005A, 0x0059, 0x0058].into_iter().zip(fisica) {
            d.pon_fis(r, v);
        }
        self.arranque_del_sintetizador(d, self.canal);
        d.fis_o(CLASSCTL, 0x0003);
        self.ganancias_originales(d);
        d.fis_o(CRS0, 0x8000);
        if self.rev >= 3 {
            for (s, r) in de_altos.iter().zip(altos).skip(4) {
                d.pon_fis(r, *s);
            }
        }
        self.corregir_tabla();
        self.umbral_de_senal(d);
        Ok(())
    }
}
