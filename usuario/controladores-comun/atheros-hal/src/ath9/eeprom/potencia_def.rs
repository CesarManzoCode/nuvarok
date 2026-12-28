//! AR5416, AR9160 y AR9280: la EEPROM de dos bandas. La primera cabecera modal
//! es la de 5 GHz y la segunda la de 2,4.

use super::comun::{Pier, curvas, rodear};
use super::mapa::{base_def, def, modal_def as m, pier_abierto, pier_def};
use super::potencia::{Fuente, codigo, tasa};
use crate::acceso::sm;
use crate::ath9::Ath9;
use crate::ath9::regs::{p2, r};
use crate::canal::CanalAth;

impl Ath9 {
    fn modal_def(canal: CanalAth) -> usize {
        def::MODAL_HEADER + if canal.es_5g() { 0 } else { m::TAM }
    }

    pub(super) fn placa_def(&mut self, canal: CanalAth) {
        let md = Self::modal_def(canal);
        let v = self.v;
        let rev = self.eep.d.revision;
        let es_2g = !canal.es_5g();
        let comun = self.eep.u32(md + m::ANT_CTRL_COMMON);
        self.r.escribir(p2::AR_PHY_SWITCH_COM, comun & 0xffff);
        for i in 0..if v.es_9280() { 2 } else { 3 } {
            let d = self.desplazamiento_cadena(i);
            let cadena = self.eep.u32(md + m::ANT_CTRL_CHAIN + 4 * i);
            self.r.escribir(p2::AR_PHY_SWITCH_CHAIN_0 + d, cadena);
            let iq = sm(self.eep.u8(md + m::IQ_CAL_I_CH + i).into(), p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF)
                | sm(self.eep.u8(md + m::IQ_CAL_Q_CH + i).into(), p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF);
            let mascara = p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF | p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF;
            self.r.cambiar(p2::AR_PHY_TIMING_CTRL4 + d, mascara, iq);
            self.ganancias_def(md, d, i, es_2g);
        }
        let e = |ah: &Ath9, c: usize| u32::from(ah.eep.u8(md + c));
        if v.desde_9280() {
            let (ob, db, ob1, db1) = (e(self, m::OB), e(self, m::DB), e(self, m::OB_CH1), e(self, m::DB_CH1));
            if es_2g {
                self.analogico(r::AR_AN_RF2G1_CH0, r::AR_AN_RF2G1_CH0_OB, ob);
                self.analogico(r::AR_AN_RF2G1_CH0, r::AR_AN_RF2G1_CH0_DB, db);
                self.analogico(r::AR_AN_RF2G1_CH1, r::AR_AN_RF2G1_CH1_OB, ob1);
                self.analogico(r::AR_AN_RF2G1_CH1, r::AR_AN_RF2G1_CH1_DB, db1);
            } else {
                self.analogico(r::AR_AN_RF5G1_CH0, r::AR_AN_RF5G1_CH0_OB5, ob);
                self.analogico(r::AR_AN_RF5G1_CH0, r::AR_AN_RF5G1_CH0_DB5, db);
                self.analogico(r::AR_AN_RF5G1_CH1, r::AR_AN_RF5G1_CH1_OB5, ob1);
                self.analogico(r::AR_AN_RF5G1_CH1, r::AR_AN_RF5G1_CH1_DB5, db1);
            }
            let xpa = e(self, m::XPA_BIAS_LVL);
            let lna = e(self, m::LNA_CTL);
            self.analogico(r::AR_AN_TOP2, r::AR_AN_TOP2_XPABIAS_LVL, xpa);
            self.analogico(r::AR_AN_TOP2, r::AR_AN_TOP2_LOCALBIAS, u32::from(lna & 0x20 != 0));
            self.r.fijar_campo(p2::AR_PHY_XPA_CFG, p2::AR_PHY_FORCE_XPA_CFG, u32::from(lna & 0x40 != 0));
        }
        let asentado = e(self, m::SWITCH_SETTLING);
        self.r.fijar_campo(p2::AR_PHY_SETTLING, p2::AR_PHY_SETTLING_SWITCH, asentado);
        let adc = e(self, m::ADC_DESIRED_SIZE);
        self.r.fijar_campo(p2::AR_PHY_DESIRED_SZ, p2::AR_PHY_DESIRED_SZ_ADC, adc);
        if !v.desde_9280() {
            let pga = e(self, m::PGA_DESIRED_SIZE);
            self.r.fijar_campo(p2::AR_PHY_DESIRED_SZ, p2::AR_PHY_DESIRED_SZ_PGA, pga);
        }
        let (fin_xpa, inicio_xpa) = (e(self, m::TX_END_TO_XPA_OFF), e(self, m::TX_FRAME_TO_XPA_ON));
        self.r.escribir(
            p2::AR_PHY_RF_CTL4,
            sm(fin_xpa, p2::AR_PHY_RF_CTL4_TX_END_XPAA_OFF)
                | sm(fin_xpa, p2::AR_PHY_RF_CTL4_TX_END_XPAB_OFF)
                | sm(inicio_xpa, p2::AR_PHY_RF_CTL4_FRAME_XPAA_ON)
                | sm(inicio_xpa, p2::AR_PHY_RF_CTL4_FRAME_XPAB_ON),
        );
        let fin_rx = e(self, m::TX_END_TO_RX_ON);
        self.r.fijar_campo(p2::AR_PHY_RF_CTL3, p2::AR_PHY_TX_END_TO_A2_RX_ON, fin_rx);
        let umbral = e(self, m::THRESH62);
        if v.desde_9280() {
            self.r.fijar_campo(p2::AR_PHY_CCA, p2::AR9280_PHY_CCA_THRESH62, umbral);
            self.r.fijar_campo(p2::AR_PHY_EXT_CCA0, p2::AR_PHY_EXT_CCA0_THRESH62, umbral);
        } else {
            self.r.fijar_campo(p2::AR_PHY_CCA, p2::AR_PHY_CCA_THRESH62, umbral);
            self.r.fijar_campo(p2::AR_PHY_EXT_CCA, p2::AR_PHY_EXT_CCA_THRESH62, umbral);
        }
        if rev >= 2 {
            let (datos, pa) = (e(self, m::TX_FRAME_TO_DATA_START), e(self, m::TX_FRAME_TO_PA_ON));
            self.r.fijar_campo(p2::AR_PHY_RF_CTL2, p2::AR_PHY_TX_END_DATA_START, datos);
            self.r.fijar_campo(p2::AR_PHY_RF_CTL2, p2::AR_PHY_TX_END_PA_ON, pa);
        }
        if rev >= 3 && canal.es_40() {
            let lento = e(self, m::SW_SETTLE_HT40);
            self.r.fijar_campo(p2::AR_PHY_SETTLING, p2::AR_PHY_SETTLING_SWITCH, lento);
        }
        let varios = e(self, m::MISC_BITS);
        if v.desde_9280() && rev >= 19 {
            self.r.fijar_campo(p2::AR_PHY_CCK_TX_CTRL, p2::AR_PHY_CCK_TX_CTRL_TX_DAC_SCALE_CCK, varios);
        }
        if v.es_9280() && rev >= 20 {
            let bajo = u32::from(self.eep.u8(base_def::DAC_LP_MODE));
            let modo = if !es_2g && self.eep.u8(base_def::DAC_HI_PWR_MODE_5_G) != 0 { 0 } else { bajo };
            self.r.fijar_campo(r::AR_AN_TOP1, r::AR_AN_TOP1_DACIPMODE, modo);
            self.r.pausa_us(100);
            self.r.fijar_campo(p2::AR_PHY_FRAME_CTL, p2::AR_PHY_FRAME_CTL_TX_CLIP, varios >> 2);
            let escala = u32::from(self.eep.u8(base_def::DESIRED_SCALE_CCK));
            self.r.fijar_campo(p2::AR_PHY_TX_PWRCTRL9, p2::AR_PHY_TX_DESIRED_SCALE_CCK, escala);
        }
    }

    fn ganancias_def(&mut self, md: usize, d: u32, i: usize, es_2g: bool) {
        let v = self.v;
        let mut atenuacion = if es_2g { 23 } else { 44 };
        let e = |ah: &Ath9, c: usize| u32::from(ah.eep.u8(md + c + i));
        let margen = e(self, m::RX_TX_MARGIN_CH);
        if self.eep.d.revision >= 3 {
            atenuacion = e(self, m::TX_RX_ATTEN_CH);
            let (bsw_m, bsw_a) = (e(self, m::BSW_MARGIN), e(self, m::BSW_ATTEN));
            let reg = p2::AR_PHY_GAIN_2GHZ + d;
            if v.desde_9280() {
                let (x2m, x2a) = (e(self, m::XATTEN2_MARGIN), e(self, m::XATTEN2_DB));
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN1_MARGIN, bsw_m);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN1_DB, bsw_a);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN2_MARGIN, x2m);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN2_DB, x2a);
            } else {
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_BSW_MARGIN, bsw_m);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_BSW_ATTEN, bsw_a);
            }
        }
        let rx = p2::AR_PHY_RXGAIN + d;
        if v.desde_9280() {
            self.r.fijar_campo(rx, p2::AR9280_PHY_RXGAIN_TXRX_ATTEN, atenuacion);
            self.r.fijar_campo(rx, p2::AR9280_PHY_RXGAIN_TXRX_MARGIN, margen);
        } else {
            self.r.fijar_campo(rx, p2::AR_PHY_RXGAIN_TXRX_ATTEN, atenuacion);
            self.r.fijar_campo(p2::AR_PHY_GAIN_2GHZ + d, p2::AR_PHY_GAIN_2GHZ_RXTX_MARGIN, margen);
        }
    }

    /// En AR9160 el sesgo del amplificador externo va dentro de la tabla
    /// `addac`, según la frecuencia.
    pub(crate) fn ajustar_addac(&mut self, canal: CanalAth) {
        self.calibracion.sesgo_addac = None;
        if !self.v.es_9160() || self.eep.sesgo_salida(canal).is_none() || self.eep.d.revision < 7 {
            return;
        }
        let md = Self::modal_def(canal);
        let es_2g = !canal.es_5g();
        let mut nivel = u32::from(self.eep.u8(md + m::XPA_BIAS_LVL));
        if nivel == 0xff {
            let buscado = codigo(canal.centro(), es_2g);
            let por_frecuencia = |i: usize| self.eep.u16(md + m::XPA_BIAS_LVL_FREQ + 2 * i);
            nivel = u32::from(por_frecuencia(0) >> 14);
            for i in 1..3 {
                let v = por_frecuencia(i);
                if v == 0 || u16::from(buscado) < v & 0xff {
                    break;
                }
                nivel = u32::from(v >> 14);
            }
        }
        self.calibracion.sesgo_addac = Some(if es_2g {
            (7, (0x18, (nivel << 3) & 0x18))
        } else {
            (6, (0xc0, (nivel << 6) & 0xc0))
        });
    }

    pub(super) fn potencia_def(&mut self, canal: CanalAth) {
        let cinco = canal.es_5g();
        let fuente = Fuente {
            cck: (def::CAL_TARGET_POWER_CCK, if cinco { 0 } else { 3 }),
            ofdm: if cinco { (def::CAL_TARGET_POWER5_G, 8) } else { (def::CAL_TARGET_POWER2_G, 4) },
            ht20: if cinco { (def::CAL_TARGET_POWER5_GHT20, 8) } else { (def::CAL_TARGET_POWER2_GHT20, 4) },
            ht40: if cinco { (def::CAL_TARGET_POWER5_GHT40, 8) } else { (def::CAL_TARGET_POWER2_GHT40, 4) },
            ctl_indices: (def::CTL_INDEX, 24),
            ctl_datos: def::CTL_DATA,
            ctl_cadenas: 3,
            ctl_bordes: 8,
        };
        let tasas = self.tasas_clasicas(canal, &fuente);
        self.curvas_def(canal);
        let md = Self::modal_def(canal);
        let rev = self.eep.d.revision;
        let extra = if rev >= 2 { self.eep.u8(md + m::HT40_POWER_INC_FOR_PDADC) } else { 2 };
        let desplazamiento = if self.v.desde_9280() { self.desplazamiento_def() } else { 0 };
        let resta = if self.v.desde_9280() && self.eep.d.lazo_abierto && !cinco { 2 } else { 0 };
        debug_assert!(tasas.len() == tasa::TOTAL);
        self.escribir_tasas(canal, &tasas, desplazamiento, extra, resta);
        let menos = u32::from(self.eep.u8(md + m::PWR_DECREASE_FOR3_CHAIN) & 0x3f) << 6
            | u32::from(self.eep.u8(md + m::PWR_DECREASE_FOR2_CHAIN) & 0x3f);
        self.r.escribir(p2::AR_PHY_POWER_TX_SUB, menos);
    }

    /// Desde qué potencia (dBm) empieza la tabla del detector.
    fn desplazamiento_def(&self) -> i8 {
        if self.eep.d.revision >= 21 { self.eep.i8(base_def::PWR_TABLE_OFFSET) } else { -5 }
    }

    fn curvas_def(&mut self, canal: CanalAth) {
        let v = self.v;
        let cinco = canal.es_5g();
        let md = Self::modal_def(canal);
        let mascara = self.eep.u8(md + m::XPD_GAIN);
        let de_eeprom = (self.eep.d.revision >= 2).then(|| self.eep.u8(md + m::PD_GAIN_OVERLAP));
        let solape = self.solape_detector(de_eeprom);
        let desplazamiento = self.desplazamiento_def();
        let (frecuencias, piers, datos) = if cinco {
            (def::CAL_FREQ_PIER5_G, 8, def::CAL_PIER_DATA5_G)
        } else {
            (def::CAL_FREQ_PIER2_G, 4, def::CAL_PIER_DATA2_G)
        };
        let abierto = v.desde_9280() && self.eep.d.lazo_abierto;
        if abierto && !cinco {
            self.calibracion.pdadc_inicial = self.eep.u8(datos + pier_abierto::VPD_PDG).into();
        }
        let ganancias = self.poner_ganancias_detector(mascara, 4, true);
        let buscado = codigo(canal.centro(), !cinco);
        for i in 0..3 {
            if self.eep.d.tx & (1 << i) == 0 {
                continue;
            }
            let d = self.desplazamiento_cadena(i);
            let base = datos + i * piers * pier_def::TAM;
            let (mut cortes, mut pdadc) = if abierto {
                let pdadc = self.lazo_abierto_def(frecuencias, piers, base, buscado);
                ([0x38u16; 4], pdadc)
            } else {
                let e = &self.eep;
                let canales = e.trozo(frecuencias, piers).unwrap_or(&[]);
                let c = curvas(
                    buscado,
                    canales,
                    |p| {
                        let pier = base + p * pier_def::TAM;
                        let mut salida = Pier::default();
                        for g in 0..4 {
                            salida.pwr[g] = e.trozo(pier + pier_def::PWR_PDG + 5 * g, 5).unwrap_or(&[]);
                            salida.vpd[g] = e.trozo(pier + pier_def::VPD_PDG + 5 * g, 5).unwrap_or(&[]);
                        }
                        salida
                    },
                    ganancias,
                    solape,
                    v.desde_9280(),
                    None,
                );
                (c.limites, c.pdadc)
            };
            // Si la tabla no empieza en -5 dBm se corren los cortes y la tabla.
            if v.desde_9280() {
                let salto = (i32::from(desplazamiento) + 5) * 2;
                if salto != 0 {
                    for c in cortes.iter_mut() {
                        *c = (i32::from(*c) - salto).clamp(0, 63) as u16;
                    }
                }
                let tope = 63u16.saturating_sub(solape);
                for c in cortes.iter_mut() {
                    *c = (*c).min(tope);
                }
                if salto > 0 {
                    let salto = (salto as usize).min(127);
                    pdadc.copy_within(salto.., 0);
                    let ultimo = pdadc[127 - salto];
                    pdadc[128 - salto..].fill(ultimo);
                }
            }
            if abierto {
                let todos = [0x38u16; 4];
                self.escribir_cortes(d, 6, &todos);
            } else {
                self.escribir_cortes(d, solape, &cortes);
            }
            self.escribir_pdadc(d, &pdadc);
        }
    }

    /// Lazo abierto: se elige la ganancia de partida de la tabla de ganancias y
    /// la tabla del detector es un escalón en la potencia calibrada.
    fn lazo_abierto_def(&mut self, frecuencias: usize, piers: usize, base: usize, buscado: u8) -> [u8; 128] {
        let canales = self.eep.trozo(frecuencias, piers).unwrap_or(&[]);
        let n = canales.iter().take_while(|&&c| c != 0xff).count();
        let (izq, der) = rodear(buscado, &canales[..n]);
        let pwr = |p: usize| self.eep.u8(base + p * pier_abierto::TAM + pier_abierto::PWR_PDG);
        let pcdac = self.eep.u8(base + der * pier_abierto::TAM + pier_abierto::PCDAC);
        let potencia = (u16::from(pwr(izq)) + u16::from(pwr(der))) / 2;
        let ganancias = &self.calibracion.ganancias_originales;
        let mut indice = 0;
        while indice < ganancias.len() - 1 && u32::from(pcdac) > ganancias[indice] {
            indice += 1;
        }
        self.r.fijar_campo(p2::AR_PHY_TX_PWRCTRL6_0, p2::AR_PHY_TX_PWRCTRL_ERR_EST_MODE, 3);
        self.r.fijar_campo(p2::AR_PHY_TX_PWRCTRL6_1, p2::AR_PHY_TX_PWRCTRL_ERR_EST_MODE, 3);
        self.r.fijar_campo(p2::AR_PHY_TX_PWRCTRL7, p2::AR_PHY_TX_PWRCTRL_INIT_TX_GAIN, indice as u32);
        let mut pdadc = [0xffu8; 128];
        pdadc[..usize::from(potencia / 2).min(128)].fill(0);
        pdadc
    }
}
