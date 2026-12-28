//! La calibración de la radio 2050 y la medida de la ganancia del lazo interno,
//! que alimentan las demás calibraciones.

use controlador::espera;

use crate::d11::{CANAL_EXT, D11, FISICA_0};
use crate::sprom::placa_con;

use super::{
    ANALOGOVER, ANALOGOVERVAL, CLASSCTL, CRS0, FisicaG, LO_CTL, LO_LEAKAGE, LO_MASK, PGACTL, PHY_RADIO, RFOVER,
    RFOVERVAL, SYNCCTL,
};

// Qué del lazo se enciende al medir: amplificador de entrada, detector de
// potencia y conversor.
const MEDIR_A: u8 = 0b011;
const MEDIR_B: u8 = 0b001;
const MEDIR_C: u8 = 0b101;
const MEDIR_D: u8 = 0b100;

impl FisicaG {
    /// El valor de `RFOVERVAL` para medir con el lazo como pide `que`.
    fn sobreescritura_de_lazo(&self, que: u8) -> u16 {
        if !self.gmode {
            return 0;
        }
        let externo = self.rev >= 7 && self.con(placa_con::LNA_EXTERNO);
        if !self.hay_lazo() {
            let v = match que {
                MEDIR_A => 0x0FB2,
                MEDIR_B => 0x00B2,
                MEDIR_C => 0x30B2,
                _ => 0x30B3,
            };
            return match (externo, que) {
                (false, _) => v,
                (true, MEDIR_A) => 0x8FB2,
                (true, MEDIR_B) => 0x80B2,
                (true, MEDIR_C) => 0x20B2,
                (true, _) => 0x20B3,
            };
        }
        let mut lazo = i32::from(self.oscilador.ganancia_lazo) + if self.radio_rev == 8 { 0x3E } else { 0x26 };
        let mut lna: u16 = if lazo >= 0x46 {
            lazo -= 0x46;
            0x3000
        } else if lazo >= 0x3A {
            lazo -= 0x3A;
            0x1000
        } else if lazo >= 0x2E {
            lazo -= 0x2E;
            0x2000
        } else {
            lazo -= 0x10;
            0
        };
        let mut pasos = 16u16;
        for i in 0..16u16 {
            lazo -= i32::from(i) * 6;
            if lazo < 6 {
                pasos = i;
                break;
            }
        }
        if externo && lna != 0 {
            lna |= 0x8000;
        }
        lna |= pasos << 8;
        match (externo, que) {
            (false, MEDIR_A) => 0x0F92,
            (false, MEDIR_B | MEDIR_C) => 0x0092 | lna,
            (false, _) => 0x0093 | lna,
            (true, MEDIR_A) => 0x8F92,
            (true, MEDIR_B) => 0x8092 | lna,
            (true, MEDIR_C) => 0x2092 | lna,
            (true, _) => 0x2093 | lna,
        }
    }

    fn sobreescritura(&self) -> u16 {
        if self.rev >= 7 && self.con(placa_con::LNA_EXTERNO) { 0x09B3 } else { 0x01B3 }
    }

    fn calibracion_del_nucleo_de_radio(d: &D11) -> u16 {
        const TABLA: [u16; 16] = [0x02, 0x03, 0x01, 0x0F, 0x06, 0x07, 0x05, 0x0F, 0x0A, 0x0B, 0x09, 0x0F, 0x0E, 0x0F, 0x0D, 0x0F];
        let r = d.rad(0x0060);
        let i = usize::from((r & 0x001E) >> 1);
        (TABLA[i] << 1) | (r & 1) | 0x0020
    }

    /// Una pasada por las tres posiciones del conversor.
    fn medida(&self, d: &D11, espera_final: u64) {
        let lazo = self.gmode || self.rev >= 2;
        for (que, pga) in [(MEDIR_C, 0xAFB0), (MEDIR_C, 0xEFB0), (MEDIR_D, 0xFFF0)] {
            if lazo {
                d.pon_fis(RFOVERVAL, self.sobreescritura_de_lazo(que));
            }
            d.pon_fis(PGACTL, pga);
            espera::pausa_us(if pga == 0xFFF0 { espera_final } else { 10 });
        }
    }

    fn fin_de_medida(&self, d: &D11) {
        d.pon_fis(0x0058, 0);
        if self.gmode || self.rev >= 2 {
            d.pon_fis(RFOVERVAL, self.sobreescritura_de_lazo(MEDIR_C));
        }
        d.pon_fis(PGACTL, 0xAFB0);
    }

    /// Busca el valor del registro 0x78 de la radio con el que la fuga medida
    /// iguala a la de referencia.
    pub(super) fn iniciar_radio(&mut self, d: &D11) -> u16 {
        let radio = [d.rad(0x43), d.rad(0x51), d.rad(0x52)];
        let fisica = [d.fis(PGACTL), d.fis(0x005A), d.fis(0x0059), d.fis(0x0058)];
        let con_lazo = self.gmode || self.rev >= 2;
        let mut sobre = [0u16; 8];
        if con_lazo {
            let cuales = [RFOVER, RFOVERVAL, ANALOGOVER, ANALOGOVERVAL, CRS0, CLASSCTL, LO_MASK, LO_CTL];
            for (s, r) in sobre.iter_mut().zip(cuales) {
                *s = d.fis(r);
            }
            d.fis_o(ANALOGOVER, 0x0003);
            d.fis_y(ANALOGOVERVAL, 0xFFFC);
            d.fis_y(CRS0, 0x7FFF);
            d.fis_y(CLASSCTL, 0xFFFC);
            if self.hay_lazo() {
                d.pon_fis(LO_MASK, if self.rev >= 3 { 0xC020 } else { 0x8020 });
                d.pon_fis(LO_CTL, 0);
            }
            d.pon_fis(RFOVERVAL, self.sobreescritura_de_lazo(MEDIR_A));
            d.pon_fis(RFOVER, self.sobreescritura());
        }
        d.ms16(PHY_RADIO, !0, 0x8000);
        let sincronismo = d.fis(SYNCCTL);
        d.fis_y(SYNCCTL, 0xFF7F);
        let (reg_3e6, reg_3f4) = (d.r16(FISICA_0), d.r16(CANAL_EXT));
        if self.analog == 0 {
            d.w16(FISICA_0, 0x0122);
        } else {
            if self.analog >= 2 {
                d.fis_ms(0x0003, 0xFFBF, 0x0040);
            }
            d.ms16(CANAL_EXT, !0, 0x2000);
        }
        let nucleo = Self::calibracion_del_nucleo_de_radio(d);
        if con_lazo {
            d.pon_fis(RFOVERVAL, self.sobreescritura_de_lazo(MEDIR_A));
        }
        d.pon_fis(PGACTL, 0xBFAF);
        d.pon_fis(0x002B, 0x1403);
        if con_lazo {
            d.pon_fis(RFOVERVAL, self.sobreescritura_de_lazo(MEDIR_B));
        }
        d.pon_fis(PGACTL, 0xBFA0);
        d.rad_o(0x0051, 0x0004);
        if self.radio_rev == 8 {
            d.pon_rad(0x0043, 0x001F);
        } else {
            d.pon_rad(0x0052, 0);
            d.rad_ms(0x0043, 0xFFF0, 0x0009);
        }
        d.pon_fis(0x0058, 0);

        // La fuga de referencia.
        let mut referencia = 0u32;
        for _ in 0..16 {
            d.pon_fis(0x005A, 0x0480);
            d.pon_fis(0x0059, 0xC810);
            d.pon_fis(0x0058, 0x000D);
            self.medida(d, 20);
            referencia = referencia.wrapping_add(u32::from(d.fis(LO_LEAKAGE)));
            self.fin_de_medida(d);
        }
        espera::pausa_us(10);
        d.pon_fis(0x0058, 0);
        referencia = referencia.wrapping_add(1) >> 9;

        // Se prueba cada valor hasta pasar la referencia. El acumulado arrastra
        // el resto de la vuelta anterior.
        let mut fuga = 0u32;
        let mut hallado = None;
        let mut ultimo = 0u16;
        for i in 0..16u8 {
            ultimo = (u16::from(i.reverse_bits() >> 4) << 1) | 0x0020;
            d.pon_rad(0x0078, ultimo);
            espera::pausa_us(10);
            for _ in 0..16 {
                d.pon_fis(0x005A, 0x0D80);
                d.pon_fis(0x0059, 0xC810);
                d.pon_fis(0x0058, 0x000D);
                self.medida(d, 10);
                fuga = fuga.wrapping_add(u32::from(d.fis(LO_LEAKAGE)));
                self.fin_de_medida(d);
            }
            fuga = fuga.wrapping_add(1) >> 8;
            if referencia < fuga {
                hallado = Some(i);
                break;
            }
        }

        d.pon_fis(PGACTL, fisica[0]);
        d.pon_rad(0x0051, radio[1]);
        d.pon_rad(0x0052, radio[2]);
        d.pon_rad(0x0043, radio[0]);
        d.pon_fis(0x005A, fisica[1]);
        d.pon_fis(0x0059, fisica[2]);
        d.pon_fis(0x0058, fisica[3]);
        d.w16(FISICA_0, reg_3e6);
        if self.analog != 0 {
            d.w16(CANAL_EXT, reg_3f4);
        }
        d.pon_fis(SYNCCTL, sincronismo);
        self.arranque_del_sintetizador(d, self.canal);
        if self.gmode {
            d.ms16(PHY_RADIO, 0x7FFF, 0);
            let cuales = [RFOVER, RFOVERVAL, ANALOGOVER, ANALOGOVERVAL, CRS0, CLASSCTL];
            for (s, r) in sobre.iter().zip(cuales) {
                d.pon_fis(r, *s);
            }
            if self.hay_lazo() {
                d.pon_fis(LO_MASK, sobre[6]);
                d.pon_fis(LO_CTL, sobre[7]);
            }
        }
        // Si ninguno pasó la referencia vale el último probado; si no, la
        // calibración del núcleo de radio.
        if hallado.is_none() { ultimo } else { nucleo }
    }

    /// La ganancia del camino de recepción, midiendo la propia señal devuelta
    /// por el lazo.
    pub(super) fn ganancia_del_lazo(&mut self, d: &D11) {
        let cuales: [u16; 11] =
            [CRS0, 0x0001, RFOVER, RFOVERVAL, 0x005A, 0x0059, 0x0058, 0x000A, 0x0003, LO_MASK, LO_CTL];
        let mut guardado = [0u16; 11];
        for (s, r) in guardado.iter_mut().zip(cuales) {
            *s = d.fis(r);
        }
        let analogicos = (self.rev != 1).then(|| (d.fis(ANALOGOVER), d.fis(ANALOGOVERVAL)));
        let (b2b, pga_ctl) = (d.fis(0x002B), d.fis(PGACTL));
        let atenuacion_bb = self.atenuacion.bb;
        let radio = [d.rad(0x52), d.rad(0x43), d.rad(0x7A)];

        d.fis_y(CRS0, 0x3FFF);
        d.fis_o(0x0001, 0x8000);
        d.fis_o(RFOVER, 0x0002);
        d.fis_y(RFOVERVAL, 0xFFFD);
        d.fis_o(RFOVER, 0x0001);
        d.fis_y(RFOVERVAL, 0xFFFE);
        if self.rev != 1 {
            d.fis_o(ANALOGOVER, 0x0001);
            d.fis_y(ANALOGOVERVAL, 0xFFFE);
            d.fis_o(ANALOGOVER, 0x0002);
            d.fis_y(ANALOGOVERVAL, 0xFFFD);
        }
        d.fis_o(RFOVER, 0x000C);
        d.fis_o(RFOVERVAL, 0x000C);
        d.fis_o(RFOVER, 0x0030);
        d.fis_ms(RFOVERVAL, 0xFFCF, 0x0010);
        d.pon_fis(0x005A, 0x0780);
        d.pon_fis(0x0059, 0xC810);
        d.pon_fis(0x0058, 0x000D);
        d.fis_o(0x000A, 0x2000);
        if self.rev != 1 {
            d.fis_o(ANALOGOVER, 0x0004);
            d.fis_y(ANALOGOVERVAL, 0xFFFB);
        }
        d.fis_ms(0x0003, 0xFF9F, 0x0040);
        if self.radio_rev == 8 {
            d.pon_rad(0x0043, 0x000F);
        } else {
            d.pon_rad(0x0052, 0);
            d.rad_ms(0x0043, 0xFFF0, 0x0009);
        }
        self.atenuar_banda_base(d, 11);
        d.pon_fis(LO_MASK, if self.rev >= 3 { 0xC020 } else { 0x8020 });
        d.pon_fis(LO_CTL, 0);
        d.fis_ms(0x002B, 0xFFC0, 0x0001);
        d.fis_ms(0x002B, 0xC0FF, 0x0800);
        d.fis_o(RFOVER, 0x0100);
        d.fis_y(RFOVERVAL, 0xCFFF);
        if self.con(placa_con::LNA_EXTERNO) && self.rev >= 7 {
            d.fis_o(RFOVER, 0x0800);
            d.fis_o(RFOVERVAL, 0x8000);
        }
        d.rad_y(0x007A, 0x00F7);

        // Se sube la ganancia hasta que la fuga llega al umbral.
        let prueba = |d: &D11, j: u16| {
            d.fis_ms(RFOVERVAL, 0xF0FF, j << 8);
            d.fis_ms(PGACTL, 0x0FFF, 0xA000);
            d.fis_o(PGACTL, 0xF000);
            espera::pausa_us(20);
            d.fis(LO_LEAKAGE) >= 0x0DFC
        };
        let vueltas: u16 = if self.radio_rev == 8 { 15 } else { 9 };
        let (mut fuera, mut dentro) = (vueltas, 16u16);
        'busqueda: for i in 0..vueltas {
            for j in 0..16u16 {
                d.pon_rad(0x0043, i);
                if prueba(d, j) {
                    (fuera, dentro) = (i, j);
                    break 'busqueda;
                }
            }
        }
        let mut conmutador: i16 = 0x18;
        if dentro >= 8 {
            d.fis_o(RFOVERVAL, 0x0030);
            conmutador = 0x1B;
            for j in dentro - 8..16 {
                conmutador -= 3;
                if prueba(d, j) {
                    break;
                }
            }
        }

        if let Some((a, v)) = analogicos {
            d.pon_fis(ANALOGOVER, a);
            d.pon_fis(ANALOGOVERVAL, v);
        }
        for (s, r) in guardado.iter().zip(cuales).skip(4) {
            d.pon_fis(r, *s);
        }
        d.pon_fis(0x002B, b2b);
        d.pon_fis(PGACTL, pga_ctl);
        self.atenuar_banda_base(d, atenuacion_bb);
        d.pon_rad(0x0052, radio[0]);
        d.pon_rad(0x0043, radio[1]);
        d.pon_rad(0x007A, radio[2]);
        d.pon_fis(RFOVER, guardado[2] | 0x0003);
        espera::pausa_us(10);
        d.pon_fis(RFOVER, guardado[2]);
        d.pon_fis(RFOVERVAL, guardado[3]);
        d.pon_fis(CRS0, guardado[0]);
        d.pon_fis(0x0001, guardado[1]);
        self.oscilador.ganancia_lazo = (dentro as i16) * 6 - (fuera as i16) * 4 - 11;
        self.oscilador.ganancia_conmutador = conmutador * 2;
    }
}
