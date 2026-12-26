//! AR9300 en adelante: los ajustes de la placa (conmutadores de antena,
//! atenuadores, regulador, cristal, termómetro) y la potencia por tasa.

use super::comun::potencia_por_cadena;
use super::mapa::{ar9300 as e, base_9300 as b, extension_1 as x1, extension_2 as x2, modal_9300 as m, pier_9300 as pier};
use crate::acceso::sm;
use crate::ath9::Ath9;
use crate::ath9::gpio;
use crate::ath9::regs::{p3, r};
use crate::canal::CanalAth;
use crate::regulacion::{self, Borde, frecuencia, modo};

/// Tasas de la tabla de potencias de AR9300: 4 OFDM, 4 CCK y 14 MCS por ancho.
const TASAS: usize = 36;
const CCK: usize = 4;
const HT20: usize = 8;
const HT40: usize = 22;

/// El redondeo que usa el chip al interpolar.
fn interpolar(x: i32, xa: i32, xb: i32, ya: i32, yb: i32) -> i32 {
    if xa == xb {
        return ya;
    }
    let bf = 2 * (yb - ya) * (x - xa) / (xb - xa);
    ya + bf / 2 + bf % 2
}

/// El valor en `x` a partir del punto más cercano por abajo y por arriba.
fn entre(x: i32, puntos: &[(i32, i32)]) -> i32 {
    let abajo = puntos.iter().filter(|p| p.0 <= x).max_by_key(|p| p.0);
    let arriba = puntos.iter().filter(|p| p.0 >= x).min_by_key(|p| p.0);
    match (abajo, arriba) {
        (Some(a), Some(b)) => interpolar(x, a.0, b.0, a.1, b.1),
        (Some(a), None) => a.1,
        (None, Some(b)) => b.1,
        (None, None) => 0,
    }
}

impl Ath9 {
    fn modal_9300(canal: CanalAth) -> usize {
        if canal.es_5g() { e::MODAL_HEADER5_G } else { e::MODAL_HEADER2_G }
    }

    fn base(&self, campo: usize) -> u8 {
        self.eep.u8(e::BASE_EEP_HEADER + campo)
    }

    pub(super) fn placa_9300(&mut self, canal: CanalAth) {
        let md = Self::modal_9300(canal);
        let v = self.v;
        let de_modal = |ah: &Ath9, c: usize| u32::from(ah.eep.u8(md + c));
        let rasgos = self.base(b::FEATURE_ENABLE);
        let varios = self.base(b::MISC_CONFIGURATION);

        // Momento en que se enciende el amplificador externo.
        if rasgos & 0x80 != 0 && (v.es_9380() || v.es_9580()) {
            let valor = de_modal(self, m::TX_FRAME_TO_XPA_ON);
            let campo = if canal.es_5g() {
                p3::AR_PHY_XPA_TIMING_CTL_FRAME_XPAA_ON
            } else {
                p3::AR_PHY_XPA_TIMING_CTL_FRAME_XPAB_ON
            };
            self.r.fijar_campo(p3::AR_PHY_XPA_TIMING_CTL, campo, valor);
        }
        self.sesgo_amplificador(de_modal(self, m::XPA_BIAS_LVL));
        self.conmutadores_antena(md);
        if varios & 0x01 != 0 {
            self.fuerza_de_salida();
        }
        if varios & 0x40 != 0 && v.es_9380() {
            let mut sesgo = de_modal(self, m::XLNA_BIAS_STRENGTH);
            for reg in [p3::AR_PHY_65NM_CH0_RXTX4, p3::AR_PHY_65NM_CH1_RXTX4, p3::AR_PHY_65NM_CH2_RXTX4] {
                self.r.fijar_campo(reg, p3::AR_PHY_65NM_RXTX4_XLNA_BIAS, sesgo & 3);
                sesgo >>= 2;
            }
        }
        self.atenuadores(canal, md);
        // Caída rápida de la ganancia ante señales fuertes.
        if varios & 0x10 != 0 && (v.es_9380() || v.es_9580()) {
            let actual = i32::from(self.eep.i8(md + m::QUICK_DROP));
            let valor = if canal.es_5g() {
                entre(
                    canal.mhz.into(),
                    &[
                        (5180, self.eep.i8(e::BASE_EXT1 + x1::QUICK_DROP_LOW).into()),
                        (5500, actual),
                        (5785, self.eep.i8(e::BASE_EXT1 + x1::QUICK_DROP_HIGH).into()),
                    ],
                )
            } else {
                actual
            };
            self.r.fijar_campo(p3::AR_PHY_AGC, p3::AR_PHY_AGC_QUICK_DROP, valor as u32);
        }
        self.regulador_interno(rasgos);
        if rasgos & 0x40 != 0 {
            let ajuste = u32::from(self.base(b::PARAMS_FOR_TUNING_CAPS) & 0x7f);
            let cristal = if v.es_9380() || v.es_9580() {
                0x16294
            } else if v.es_9462() || v.es_9565() {
                0x16298
            } else {
                0x16290
            };
            self.r.fijar_campo(cristal, p3::AR_CH0_XTAL_CAPINDAC, ajuste);
            self.r.fijar_campo(cristal, p3::AR_CH0_XTAL_CAPOUTDAC, ajuste);
        }
        // Umbral de canal ocupado grabado en la placa.
        let bit = if canal.es_5g() { 0x08 } else { 0x04 };
        if self.eep.u8(e::BASE_EXT1 + x1::MISC_ENABLE) & bit != 0 {
            let regs = [p3::AR_PHY_CCA_CTRL_0, p3::AR_PHY_CCA_CTRL_1, p3::AR_PHY_CCA_CTRL_2];
            for (i, reg) in regs.into_iter().enumerate() {
                if self.caps.tx & (1 << i) != 0 {
                    let umbral = de_modal(self, m::NOISE_FLOOR_THRESH_CH + i);
                    self.r.fijar_campo(reg, p3::AR_PHY_EXT_CCA0_THRESH62_1, umbral);
                }
            }
        }
        let fin = de_modal(self, m::TX_END_TO_XPA_OFF);
        self.r.fijar_campo(p3::AR_PHY_XPA_TIMING_CTL, p3::AR_PHY_XPA_TIMING_CTL_TX_END_XPAB_OFF, fin);
        self.r.fijar_campo(p3::AR_PHY_XPA_TIMING_CTL, p3::AR_PHY_XPA_TIMING_CTL_TX_END_XPAA_OFF, fin);
        self.termometro(varios);
    }

    fn sesgo_amplificador(&mut self, sesgo: u32) {
        let v = self.v;
        if v.es_9485() {
            self.r.fijar_campo(0x16284, 0xf000, sesgo);
            return;
        }
        let top = if v.es_9380() || v.es_9580() {
            0x16288
        } else if v.es_9462() || v.es_9565() {
            0x1628c
        } else {
            0x16280
        };
        self.r.fijar_campo(top, 0x300, sesgo);
        if v.es_9380() || v.es_9580() {
            let termico = 0x16290;
            self.r.fijar_campo(termico, p3::AR_CH0_THERM_XPABIASLVL_MSB, sesgo >> 2);
            self.r.fijar_campo(termico, p3::AR_CH0_THERM_XPASHORT2GND, 1);
        }
    }

    /// Qué hacen los conmutadores de antena y los amplificadores externos en
    /// cada estado, y la diversidad de AR9485 y AR9565.
    fn conmutadores_antena(&mut self, md: usize) {
        let v = self.v;
        if v.es_9485() && self.eep.d.ganancia_rx == 0 {
            self.gpio_como_salida(9, gpio::COMO_LED_DE_ATENCION);
        }
        let comun = self.eep.u32(md + m::ANT_CTRL_COMMON);
        let campo = if v.es_9462() || v.es_9565() {
            p3::AR_SWITCH_TABLE_COM_AR9462_ALL
        } else {
            p3::AR_SWITCH_TABLE_COM_ALL
        };
        self.r.fijar_campo(p3::AR_PHY_SWITCH_COM, campo, comun);
        if (v.es_9462() && v.rev >= 2) || v.es_9565() {
            let spdt = u32::from(self.eep.u16(md + m::SWITCHCOMSPDT));
            self.r.fijar_campo(p3::AR_PHY_GLB_CONTROL, p3::AR_SWITCH_TABLE_COM_SPDT_ALL, spdt);
            self.r.poner(p3::AR_PHY_GLB_CONTROL, p3::AR_BTCOEX_CTRL_SPDT_ENABLE);
        }
        let comun2 = self.eep.u32(md + m::ANT_CTRL_COMMON2);
        self.r.fijar_campo(p3::AR_PHY_SWITCH_COM_2, p3::AR_SWITCH_TABLE_COM2_ALL, comun2);
        let regs = [p3::AR_PHY_SWITCH_CHAIN_0, p3::AR_PHY_SWITCH_CHAIN_1, p3::AR_PHY_SWITCH_CHAIN_2];
        if v.es_9462() && self.caps.rx == 2 {
            let uno = u32::from(self.eep.u16(md + m::ANT_CTRL_CHAIN + 2));
            self.r.fijar_campo(regs[0], p3::AR_SWITCH_TABLE_ALL, uno);
        }
        for (i, reg) in regs.into_iter().enumerate() {
            if (self.caps.rx | self.caps.tx) & (1 << i) != 0 {
                let cadena = u32::from(self.eep.u16(md + m::ANT_CTRL_CHAIN + 2 * i));
                self.r.fijar_campo(reg, p3::AR_SWITCH_TABLE_ALL, cadena);
            }
        }
        if !v.es_9485() && !v.es_9565() {
            return;
        }
        let control = if v.es_9565() { 0xc9 } else { u32::from(self.eep.u8(e::BASE_EXT1 + x1::ANT_DIV_CONTROL)) };
        let mut valor = self.r.leer(p3::AR_PHY_MC_GAIN_CTRL) & !p3::AR_ANT_DIV_CTRL_ALL;
        valor |= sm(control & 0x3f, p3::AR_ANT_DIV_CTRL_ALL);
        valor = valor & !p3::AR_PHY_ANT_DIV_LNADIV | sm((control >> 6) & 1, p3::AR_PHY_ANT_DIV_LNADIV);
        if v.es_9565() {
            // Sin repartir antena con Bluetooth.
            valor &= !(p3::AR_PHY_ANT_DIV_LNADIV | 1 << p3::AR_PHY_ANT_SW_RX_PROT_S);
            self.r.quitar(p3::AR_BTCOEX_WL_LNADIV, p3::AR_BTCOEX_WL_LNADIV_FORCE_ON);
        }
        self.r.escribir(p3::AR_PHY_MC_GAIN_CTRL, valor);
        let rapida = self.r.leer(p3::AR_PHY_CCK_DETECT) & !p3::AR_FAST_DIV_ENABLE;
        self.r.escribir(p3::AR_PHY_CCK_DETECT, rapida | sm((control >> 7) & 1, p3::AR_FAST_DIV_ENABLE));
    }

    /// Menos corriente en las etapas de salida para las placas que lo piden.
    fn fuerza_de_salida(&mut self) {
        let cincos = |desde: &[u32]| desde.iter().fold(0u32, |v, &b| v | 5 << b);
        let uno = self.r.leer(p3::AR_PHY_65NM_CH0_BIAS1) & !0x00ff_ffc0;
        self.r.escribir(p3::AR_PHY_65NM_CH0_BIAS1, uno | cincos(&[21, 18, 15, 12, 9, 6]));
        let dos = self.r.leer(p3::AR_PHY_65NM_CH0_BIAS2) & !0xffff_ffe0;
        self.r.escribir(p3::AR_PHY_65NM_CH0_BIAS2, dos | cincos(&[29, 26, 23, 20, 17, 14, 11, 8, 5]));
        let cuatro = self.r.leer(p3::AR_PHY_65NM_CH0_BIAS4) & !0xff80_0000;
        self.r.escribir(p3::AR_PHY_65NM_CH0_BIAS4, cuatro | cincos(&[29, 26, 23]));
    }

    /// Atenuación y margen de la entrada de cada cadena; en 5 GHz pueden
    /// variar con la frecuencia.
    fn atenuadores(&mut self, canal: CanalAth, md: usize) {
        let regs = [p3::AR_PHY_EXT_ATTEN_CTL_0, p3::AR_PHY_EXT_ATTEN_CTL_1, p3::AR_PHY_EXT_ATTEN_CTL_2];
        let segun = |ah: &Ath9, cadena: usize, medio: usize, bajo: usize, alto: usize| -> u32 {
            let actual = ah.eep.u8(md + medio + cadena);
            let b = ah.eep.u8(e::BASE_EXT2 + bajo + cadena);
            if !canal.es_5g() || b == 0 {
                return actual.into();
            }
            entre(
                canal.mhz.into(),
                &[(5180, b.into()), (5500, actual.into()), (5785, ah.eep.u8(e::BASE_EXT2 + alto + cadena).into())],
            ) as u32
        };
        let db = |ah: &Ath9, c| segun(ah, c, m::XATTEN1_DB, x2::XATTEN1_DB_LOW, x2::XATTEN1_DB_HIGH);
        let margen = |ah: &Ath9, c| segun(ah, c, m::XATTEN1_MARGIN, x2::XATTEN1_MARGIN_LOW, x2::XATTEN1_MARGIN_HIGH);
        if self.v.es_9462() && self.caps.rx == 2 {
            let (d, mg) = (db(self, 1), margen(self, 1));
            self.r.fijar_campo(regs[0], p3::AR_PHY_EXT_ATTEN_CTL_XATTEN1_DB, d);
            self.r.fijar_campo(regs[0], p3::AR_PHY_EXT_ATTEN_CTL_XATTEN1_MARGIN, mg);
        }
        for (i, reg) in regs.into_iter().enumerate() {
            if self.caps.tx & (1 << i) != 0 {
                let (d, mg) = (db(self, i), margen(self, i));
                self.r.fijar_campo(reg, p3::AR_PHY_EXT_ATTEN_CTL_XATTEN1_DB, d);
                self.r.fijar_campo(reg, p3::AR_PHY_EXT_ATTEN_CTL_XATTEN1_MARGIN, mg);
            }
        }
    }

    /// Repite una escritura hasta que el regulador la toma.
    fn regulador_toma(&mut self, reg: u32, valor: u32) -> bool {
        for _ in 0..100 {
            if self.r.leer(reg) == valor {
                return true;
            }
            self.r.escribir(reg, valor);
            self.r.pausa_us(10);
        }
        self.anotar(alloc::format!("regulador interno: {:#07x} no tomó {:#010x}", reg, valor));
        false
    }

    /// El regulador conmutado del chip, o su apagado si la placa trae otro.
    fn regulador_interno(&mut self, rasgos: u8) {
        let v = self.v;
        let (pmu1, pmu2) = if v.es_9462() || v.es_9565() { (0x16340, 0x16344) } else { (0x16c40, 0x16c44) };
        if rasgos & 0x10 != 0 {
            if v.es_9485() {
                let sin = self.r.leer(pmu2) & !p3::AR_PHY_PMU2_PGM;
                self.r.escribir(pmu2, sin);
                if !self.regulador_toma(pmu2, sin) {
                    return;
                }
                let uno = 5 << 1 | 7 << 4 | 2 << 8 | 2 << 14 | 6 << 17 | 1 << 20 | 3 << 24 | 1 << 28;
                self.r.escribir(pmu1, uno);
                if !self.regulador_toma(pmu1, uno) {
                    return;
                }
                let dos = self.r.leer(pmu2) & !0xffc0_0000 | 4 << 26;
                self.r.escribir(pmu2, dos);
                if !self.regulador_toma(pmu2, dos) {
                    return;
                }
                let tres = self.r.leer(pmu2) & !0x0020_0000 | 1 << 21;
                self.r.escribir(pmu2, tres);
                self.regulador_toma(pmu2, tres);
                return;
            }
            let swreg = self.eep.u32(e::BASE_EEP_HEADER + b::SWREG);
            if v.es_9462() || v.es_9565() {
                self.r.escribir(pmu1, swreg);
            } else {
                self.r.quitar(r::AR_RTC_REG_CONTROL1, r::AR_RTC_REG_CONTROL1_SWREG_PROGRAM);
                self.r.escribir(r::AR_RTC_REG_CONTROL0, swreg);
                self.r.poner(r::AR_RTC_REG_CONTROL1, r::AR_RTC_REG_CONTROL1_SWREG_PROGRAM);
            }
            return;
        }
        if v.es_9485() {
            self.r.quitar(pmu2, p3::AR_PHY_PMU2_PGM);
            let _ = self.r.esperar("regulador interno", pmu2, p3::AR_PHY_PMU2_PGM, 0, 1_000);
            self.r.poner(pmu1, p3::AR_PHY_PMU1_PWD);
            let _ = self.r.esperar("regulador interno", pmu1, p3::AR_PHY_PMU1_PWD, p3::AR_PHY_PMU1_PWD, 1_000);
            self.r.poner(pmu2, p3::AR_PHY_PMU2_PGM);
            let _ = self.r.esperar("regulador interno", pmu2, p3::AR_PHY_PMU2_PGM, p3::AR_PHY_PMU2_PGM, 1_000);
        } else if v.es_9462() || v.es_9565() {
            self.r.poner(pmu1, p3::AR_PHY_PMU1_PWD);
        } else {
            self.r.poner(r::AR_RTC_SLEEP_CLK, r::AR_RTC_FORCE_SWREG_PRD);
        }
    }

    /// Qué cadena mide la temperatura.
    fn termometro(&mut self, varios: u8) {
        // 0 es «sin ajuste»; 1 a 3, la cadena.
        let cual = i32::from((varios >> 1) & 3) - 1;
        let regs = [p3::AR_PHY_65NM_CH0_RXTX4, p3::AR_PHY_65NM_CH1_RXTX4, p3::AR_PHY_65NM_CH2_RXTX4];
        let presentes = if self.v.es_9485() || self.v.es_9565() {
            1
        } else if self.v.es_9462() {
            3
        } else {
            7u8
        };
        for (i, reg) in regs.into_iter().enumerate() {
            if i != 0 && presentes & (1 << i) == 0 {
                continue;
            }
            self.r.fijar_campo(reg, p3::AR_PHY_65NM_CH0_RXTX4_THERM_ON_OVR, u32::from(cual >= 0));
        }
        for (i, reg) in regs.into_iter().enumerate() {
            if i != 0 && presentes & (1 << i) == 0 {
                continue;
            }
            self.r.fijar_campo(reg, p3::AR_PHY_65NM_CH0_RXTX4_THERM_ON, u32::from(cual == i as i32));
        }
        // AR9462 2.0 en adelante trae su ajuste del termómetro en la OTP.
        if self.v.es_9462() && self.v.rev >= 2 {
            self.r.leer(0x14000 + 4);
            if self.r.esperar("lectura de la OTP", 0x15f18, 0x7, 0x4, 1_000).is_ok() {
                let dato = self.r.leer(0x15f1c);
                let (ko, kg) = (dato & 0xff, (dato >> 8) & 0xff);
                if ko != 0 || kg != 0 {
                    self.r.fijar_campo(p3::AR_PHY_BB_THERM_ADC_3, p3::AR_PHY_BB_THERM_ADC_3_THERM_ADC_OFFSET, ko);
                    self.r.fijar_campo(
                        p3::AR_PHY_BB_THERM_ADC_3,
                        p3::AR_PHY_BB_THERM_ADC_3_THERM_ADC_SCALE_GAIN,
                        kg + 256,
                    );
                }
            }
        }
    }

    /// Potencia objetivo en `mhz` de una tabla: `canales` octetos codificados y
    /// por cada uno `N` potencias.
    fn objetivo_9300<const N: usize>(&self, canales: usize, potencias: usize, n: usize, mhz: u16, es_2g: bool) -> [u8; N] {
        let mut salida = [0u8; N];
        let n = n.min(8);
        let mut puntos = [(0i32, 0i32); 8];
        for (j, s) in salida.iter_mut().enumerate() {
            for (i, p) in puntos.iter_mut().enumerate().take(n) {
                *p = (
                    frecuencia(self.eep.u8(canales + i), es_2g).into(),
                    self.eep.u8(potencias + i * N + j).into(),
                );
            }
            *s = entre(mhz.into(), &puntos[..n]).clamp(0, 255) as u8;
        }
        salida
    }

    fn tasas_9300(&mut self, canal: CanalAth) -> [u8; TASAS] {
        let es_2g = !canal.es_5g();
        let mhz = canal.mhz;
        let mut t = [0u8; TASAS];
        if es_2g {
            let cck: [u8; 4] = self.objetivo_9300(e::CAL_TARGET_FREQBIN_CCK, e::CAL_TARGET_POWER_CCK, 2, mhz, true);
            t[CCK..CCK + 4].copy_from_slice(&cck);
        }
        let (f_ofdm, p_ofdm, f_20, p_20, f_40, p_40, n) = if es_2g {
            (
                e::CAL_TARGET_FREQBIN_2_G,
                e::CAL_TARGET_POWER2_G,
                e::CAL_TARGET_FREQBIN_2_GHT20,
                e::CAL_TARGET_POWER2_GHT20,
                e::CAL_TARGET_FREQBIN_2_GHT40,
                e::CAL_TARGET_POWER2_GHT40,
                3,
            )
        } else {
            (
                e::CAL_TARGET_FREQBIN_5_G,
                e::CAL_TARGET_POWER5_G,
                e::CAL_TARGET_FREQBIN_5_GHT20,
                e::CAL_TARGET_POWER5_GHT20,
                e::CAL_TARGET_FREQBIN_5_GHT40,
                e::CAL_TARGET_POWER5_GHT40,
                8,
            )
        };
        let ofdm: [u8; 4] = self.objetivo_9300(f_ofdm, p_ofdm, n, mhz, es_2g);
        t[..4].copy_from_slice(&ofdm);
        let ht20: [u8; 14] = self.objetivo_9300(f_20, p_20, n, mhz, es_2g);
        t[HT20..HT20 + 14].copy_from_slice(&ht20);
        if canal.es_40() {
            let ht40: [u8; 14] = self.objetivo_9300(f_40, p_40, n, mhz, es_2g);
            t[HT40..HT40 + 14].copy_from_slice(&ht40);
        }
        self.limitar_9300(canal, &mut t);
        t
    }

    /// Aplica los límites CTL de la EEPROM.
    fn limitar_9300(&mut self, canal: CanalAth, t: &mut [u8; TASAS]) {
        let es_2g = !canal.es_5g();
        let cadenas = self.caps.tx.count_ones();
        let tope = potencia_por_cadena(self.limite_potencia, self.eep.d.antena[usize::from(!es_2g)], cadenas);
        let grupo = regulacion::grupo(self.eep.d.dominio, self.radar_region, !es_2g);
        let (indices, canales, datos, tablas, bordes_por_tabla) = if es_2g {
            (e::CTL_INDEX_2_G, e::CTL_FREQBIN_2_G, e::CTL_POWER_DATA_2_G, 12, 4)
        } else {
            (e::CTL_INDEX_5_G, e::CTL_FREQBIN_5_G, e::CTL_POWER_DATA_5_G, 9, 8)
        };
        let eep = &self.eep;
        let lista = eep.trozo(indices, tablas).unwrap_or(&[]);
        let bordes = |i: usize| {
            let mut salida = [Borde { canal: 0xff, dato: 0 }; 8];
            for (j, borde) in salida.iter_mut().enumerate().take(bordes_por_tabla) {
                let mut dato = eep.u8(datos + i * bordes_por_tabla + j);
                if es_2g && dato & 0x3f == 0 {
                    dato |= 60;
                }
                *borde = Borde { canal: eep.u8(canales + i * bordes_por_tabla + j), dato };
            }
            salida
        };
        let ctl = |modo: u8, mhz: u16| regulacion::limite(grupo, modo, lista, bordes, mhz, es_2g).min(tope);
        let recortar = |parte: &mut [u8], lim: u8| parte.iter_mut().for_each(|p| *p = (*p).min(lim));
        if es_2g {
            recortar(&mut t[CCK..CCK + 4], ctl(modo::B, canal.mhz));
        }
        recortar(&mut t[..4], ctl(if es_2g { modo::G } else { modo::A }, canal.mhz));
        recortar(&mut t[HT20..HT20 + 14], ctl(if es_2g { modo::HT20_2G } else { modo::HT20_5G }, canal.mhz));
        if canal.es_40() {
            recortar(&mut t[HT40..HT40 + 14], ctl(if es_2g { modo::HT40_2G } else { modo::HT40_5G }, canal.centro()));
        }
    }

    fn escribir_tasas_9300(&mut self, t: &[u8; TASAS]) {
        let cuatro = |a: usize, b: usize, c: usize, d: usize| {
            let p = |i: usize| u32::from(t[i] & 0x3f);
            p(a) << 24 | p(b) << 16 | p(c) << 8 | p(d)
        };
        // Índices: OFDM 0..3, CCK 4..7, HT20 desde 8 y HT40 desde 22.
        let h = HT20;
        let q = HT40;
        let filas = [
            (0, cuatro(0, 0, 0, 0)),
            (1, cuatro(3, 2, 1, 0)),
            // El octeto 1 del registro de CCK largo está reservado.
            (2, cuatro(4, 4, 4, 4) & !0x0000_ff00),
            (3, cuatro(7, 6, 5, 4)),
            (8, cuatro(0, 4, 0, 4)),
            (4, cuatro(h + 3, h + 2, h + 1, h)),
            (5, cuatro(h + 7, h + 6, h + 5, h + 4)),
            (9, cuatro(h + 11, h + 10, h + 9, h + 8)),
            (10, cuatro(q + 13, q + 12, h + 13, h + 12)),
            (6, cuatro(q + 3, q + 2, q + 1, q)),
            (7, cuatro(q + 7, q + 6, q + 5, q + 4)),
            (11, cuatro(q + 11, q + 10, q + 9, q + 8)),
        ];
        self.r.escribir(p3::AR_PHY_TX_FORCED_GAIN, 0);
        self.r.agrupar();
        for (n, valor) in filas {
            self.r.escribir(p3::AR_PHY_POWER_TX_RATE + 4 * n, valor);
        }
        self.r.soltar();
    }

    /// La corrección medida en fábrica en cada canal de calibración y la
    /// compensación por temperatura.
    fn calibracion_9300(&mut self, canal: CanalAth) {
        let es_2g = !canal.es_5g();
        let mhz = i32::from(canal.mhz);
        let (canales, datos, n) = if es_2g {
            (e::CAL_FREQ_PIER2_G, e::CAL_PIER_DATA2_G, 3)
        } else {
            (e::CAL_FREQ_PIER5_G, e::CAL_PIER_DATA5_G, 8)
        };
        let mut correccion = [0i32; 3];
        let mut temperatura = [0i32; 3];
        let mut ruido = [(0i16, 0i16); 3];
        for cadena in 0..3 {
            let entrada = |i: usize| datos + (cadena * n + i) * pier::TAM;
            let mut puntos = [[(0i32, 0i32); 8]; 4];
            for i in 0..n {
                let f = i32::from(frecuencia(self.eep.u8(canales + i), es_2g));
                let p = entrada(i);
                let medido = self.eep.u8(p + pier::RX_TEMP_MEAS) != 0;
                let dbm = |v: i8| if medido { ((i32::from(v) + 3) >> 2) - 90 } else { 0 };
                puntos[0][i] = (f, self.eep.i8(p + pier::REF_POWER).into());
                puntos[1][i] = (f, self.eep.u8(p + pier::TEMP_MEAS).into());
                puntos[2][i] = (f, dbm(self.eep.i8(p + pier::RX_NOISEFLOOR_CAL)));
                puntos[3][i] = (f, dbm(self.eep.i8(p + pier::RX_NOISEFLOOR_POWER)));
            }
            // Un punto a más de 1 GHz no cuenta.
            let valor = |k: usize| {
                let mut cerca = [(0i32, 0i32); 8];
                let mut m = 0;
                for &p in puntos[k].iter().take(n) {
                    if (p.0 - mhz).abs() < 1000 {
                        cerca[m] = p;
                        m += 1;
                    }
                }
                entre(mhz, &cerca[..m])
            };
            correccion[cadena] = valor(0);
            temperatura[cadena] = valor(1);
            ruido[cadena] = (valor(2) as i16, valor(3) as i16);
        }
        self.calibracion.ruido_de_fabrica = ruido;

        let correcciones = [p3::AR_PHY_TPC_11_B0, p3::AR_PHY_TPC_11_B1, p3::AR_PHY_TPC_11_B2];
        let modos = [p3::AR_PHY_TPC_6_B0, p3::AR_PHY_TPC_6_B1, p3::AR_PHY_TPC_6_B2];
        for i in 0..3 {
            if i != 0 && self.caps.tx & (1 << i) == 0 {
                continue;
            }
            self.r.fijar_campo(correcciones[i], p3::AR_PHY_TPC_OLPC_GAIN_DELTA, correccion[i] as u32);
            // Control de potencia en lazo abierto.
            self.r.fijar_campo(modos[i], p3::AR_PHY_TPC_6_ERROR_EST_MODE, 3);
        }

        let pendiente = if es_2g {
            i32::from(self.eep.i8(e::MODAL_HEADER2_G + m::TEMP_SLOPE))
        } else {
            let media = i32::from(self.eep.i8(e::MODAL_HEADER5_G + m::TEMP_SLOPE));
            let baja = i32::from(self.eep.i8(e::BASE_EXT2 + x2::TEMP_SLOPE_LOW));
            if self.base(b::MISC_CONFIGURATION) & 0x20 != 0 {
                let mut puntos = [(0i32, 0i32); 8];
                for (i, p) in puntos.iter_mut().enumerate() {
                    *p = (
                        frecuencia(self.eep.u8(e::CAL_FREQ_PIER5_G + i), false).into(),
                        self.eep.i8(e::BASE_EXT1 + x1::TEMPSLOPEXTENSION + i).into(),
                    );
                }
                entre(mhz, &puntos)
            } else if baja != 0 {
                let alta = i32::from(self.eep.i8(e::BASE_EXT2 + x2::TEMP_SLOPE_HIGH));
                entre(mhz, &[(5180, baja), (5500, media), (5785, alta)])
            } else {
                media
            }
        };
        self.r.fijar_campo(p3::AR_PHY_TPC_19, p3::AR_PHY_TPC_19_ALPHA_THERM, pendiente as u32);
        if self.v.es_9462() && self.v.rev >= 2 {
            self.r.fijar_campo(p3::AR_PHY_TPC_19_B1, p3::AR_PHY_TPC_19_B1_ALPHA_THERM, pendiente as u32);
        }
        self.r.fijar_campo(p3::AR_PHY_TPC_18, p3::AR_PHY_TPC_18_THERM_CAL_VALUE, temperatura[0] as u32);
    }

    pub(super) fn potencia_9300(&mut self, canal: CanalAth) {
        let t = self.tasas_9300(canal);
        self.potencia_puesta = t.iter().copied().max().unwrap_or(0).min(63);
        self.escribir_tasas_9300(&t);
        self.calibracion_9300(canal);
        // Las tramas que genera el chip solo (ACK, CTS).
        let propia = u32::from(if canal.es_5g() { t[0] } else { t[CCK] });
        let valor = sm(propia, r::AR_TPC_ACK) | sm(propia, r::AR_TPC_CTS) | sm(0x3f, r::AR_TPC_CHIRP) | sm(0x3f, r::AR_TPC_RPT);
        self.r.escribir(r::AR_TPC, valor);
        // Sin control de potencia por trama: manda la tabla por tasa.
        self.r.escribir(p3::AR_PHY_PWRTX_MAX, 0);
    }
}
