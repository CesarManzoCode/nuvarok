//! AR9287: dos cadenas, solo 2,4 GHz, casi siempre con lazo abierto.

use super::comun::{Pier, curvas, rodear};
use super::mapa::{ar9287 as a, base_9287, modal_9287 as m, pier_9287, pier_9287_abierto};
use super::potencia::{Fuente, codigo};
use crate::acceso::sm;
use crate::ath9::Ath9;
use crate::ath9::regs::{p2, r};
use crate::canal::CanalAth;

impl Ath9 {
    pub(super) fn placa_9287(&mut self, canal: CanalAth) {
        let md = a::MODAL_HEADER;
        let e = |ah: &Ath9, c: usize| u32::from(ah.eep.u8(md + c));
        let comun = self.eep.u32(md + m::ANT_CTRL_COMMON);
        self.r.escribir(p2::AR_PHY_SWITCH_COM, comun);
        for i in 0..2 {
            let d = 0x1000 * i as u32;
            let cadena = self.eep.u32(md + m::ANT_CTRL_CHAIN + 4 * i);
            self.r.escribir(p2::AR_PHY_SWITCH_CHAIN_0 + d, cadena);
            let iq = sm(e(self, m::IQ_CAL_I_CH + i), p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF)
                | sm(e(self, m::IQ_CAL_Q_CH + i), p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF);
            let mascara = p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF | p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF;
            self.r.cambiar(p2::AR_PHY_TIMING_CTRL4 + d, mascara, iq);
            let (bm, ba) = (e(self, m::BSW_MARGIN + i), e(self, m::BSW_ATTEN + i));
            self.r.fijar_campo(p2::AR_PHY_GAIN_2GHZ + d, p2::AR_PHY_GAIN_2GHZ_XATTEN1_MARGIN, bm);
            self.r.fijar_campo(p2::AR_PHY_GAIN_2GHZ + d, p2::AR_PHY_GAIN_2GHZ_XATTEN1_DB, ba);
            let (at, mg) = (e(self, m::TX_RX_ATTEN_CH + i), e(self, m::RX_TX_MARGIN_CH + i));
            self.r.fijar_campo(p2::AR_PHY_RXGAIN + d, p2::AR9280_PHY_RXGAIN_TXRX_ATTEN, at);
            self.r.fijar_campo(p2::AR_PHY_RXGAIN + d, p2::AR9280_PHY_RXGAIN_TXRX_MARGIN, mg);
        }
        let asentado = e(self, if canal.es_40() { m::SW_SETTLE_HT40 } else { m::SWITCH_SETTLING });
        self.r.fijar_campo(p2::AR_PHY_SETTLING, p2::AR_PHY_SETTLING_SWITCH, asentado);
        let adc = e(self, m::ADC_DESIRED_SIZE);
        self.r.fijar_campo(p2::AR_PHY_DESIRED_SZ, p2::AR_PHY_DESIRED_SZ_ADC, adc);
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
        self.r.fijar_campo(p2::AR_PHY_CCA, p2::AR9280_PHY_CCA_THRESH62, umbral);
        self.r.fijar_campo(p2::AR_PHY_EXT_CCA0, p2::AR_PHY_EXT_CCA0_THRESH62, umbral);
        let salida = sm(e(self, m::DB1), r::AR9287_AN_RF2G3_DB1)
            | sm(e(self, m::DB2), r::AR9287_AN_RF2G3_DB2)
            | sm(e(self, m::OB_CCK), r::AR9287_AN_RF2G3_OB_CCK)
            | sm(e(self, m::OB_PSK), r::AR9287_AN_RF2G3_OB_PSK)
            | sm(e(self, m::OB_QAM), r::AR9287_AN_RF2G3_OB_QAM)
            | sm(e(self, m::OB_PAL_OFF), r::AR9287_AN_RF2G3_OB_PAL_OFF);
        let mascara = r::AR9287_AN_RF2G3_DB1
            | r::AR9287_AN_RF2G3_DB2
            | r::AR9287_AN_RF2G3_OB_CCK
            | r::AR9287_AN_RF2G3_OB_PSK
            | r::AR9287_AN_RF2G3_OB_QAM
            | r::AR9287_AN_RF2G3_OB_PAL_OFF;
        for reg in [r::AR9287_AN_RF2G3_CH0, r::AR9287_AN_RF2G3_CH1] {
            self.r.cambiar(reg, mascara, salida);
            self.r.pausa_us(100);
        }
        let (datos, pa) = (e(self, m::TX_FRAME_TO_DATA_START), e(self, m::TX_FRAME_TO_PA_ON));
        self.r.fijar_campo(p2::AR_PHY_RF_CTL2, p2::AR_PHY_TX_END_DATA_START, datos);
        self.r.fijar_campo(p2::AR_PHY_RF_CTL2, p2::AR_PHY_TX_END_PA_ON, pa);
        let xpa = e(self, m::XPA_BIAS_LVL);
        self.analogico(r::AR9287_AN_TOP2, r::AR9287_AN_TOP2_XPABIAS_LVL, xpa);
    }

    pub(super) fn potencia_9287(&mut self, canal: CanalAth) {
        if canal.es_5g() {
            return;
        }
        let fuente = Fuente {
            cck: (a::CAL_TARGET_POWER_CCK, 3),
            ofdm: (a::CAL_TARGET_POWER2_G, 3),
            ht20: (a::CAL_TARGET_POWER2_GHT20, 3),
            ht40: (a::CAL_TARGET_POWER2_GHT40, 3),
            ctl_indices: (a::CTL_INDEX, 12),
            ctl_datos: a::CTL_DATA,
            ctl_cadenas: 2,
            ctl_bordes: 4,
        };
        let tasas = self.tasas_clasicas(canal, &fuente);
        self.curvas_9287(canal);
        let rev = self.eep.d.revision;
        let abierto = self.eep.d.lazo_abierto;
        let extra = match (abierto, rev >= 2) {
            (true, _) => 0,
            (false, true) => self.eep.u8(a::MODAL_HEADER + m::HT40_POWER_INC_FOR_PDADC),
            (false, false) => 2,
        };
        self.escribir_tasas(canal, &tasas, -5, extra, 0);
    }

    fn curvas_9287(&mut self, canal: CanalAth) {
        let md = a::MODAL_HEADER;
        let abierto = self.eep.d.lazo_abierto;
        let mascara = self.eep.u8(md + m::XPD_GAIN);
        let de_eeprom = (self.eep.d.revision >= 2).then(|| self.eep.u8(md + m::PD_GAIN_OVERLAP));
        let solape = self.solape_detector(de_eeprom);
        if abierto {
            self.calibracion.pdadc_inicial = self.eep.u8(a::CAL_PIER_DATA2_G + pier_9287_abierto::VPD_PDG).into();
        }
        let ganancias = self.poner_ganancias_detector(mascara, 4, true);
        let buscado = codigo(canal.centro(), true);
        // En la estructura cada entrada ocupa lo del lazo abierto.
        let ancho = 3 * pier_9287_abierto::TAM;
        let salto = (i32::from(self.eep.i8(base_9287::PWR_TABLE_OFFSET)) + 5) * 2;
        for i in 0..2 {
            if self.eep.d.tx & (1 << i) == 0 {
                continue;
            }
            let d = 0x1000 * i as u32;
            let base = a::CAL_PIER_DATA2_G + i * ancho;
            if abierto {
                let canales = self.eep.trozo(a::CAL_FREQ_PIER2_G, 3).unwrap_or(&[]);
                let n = canales.iter().take_while(|&&c| c != 0xff).count();
                let (izq, der) = rodear(buscado, &canales[..n]);
                let pwr = |p: usize| i32::from(self.eep.i8(base + p * pier_9287_abierto::TAM + pier_9287_abierto::PWR_PDG));
                let potencia = (pwr(izq) + pwr(der)) / 2;
                for reg in [0xa270, 0xb270] {
                    self.r.cambiar(reg, 0x0300_0000, 0x0300_0000);
                }
                let reg = if i == 0 { 0xa398 } else { 0xb398 };
                self.r.cambiar(reg, 0x00ff_0000, (potencia as u32 & 0xff) << 16);
                continue;
            }
            // En lazo cerrado el driver original recorre las entradas seguidas,
            // sin el relleno del lazo abierto.
            let e = &self.eep;
            let canales = e.trozo(a::CAL_FREQ_PIER2_G, 3).unwrap_or(&[]);
            let c = curvas(
                buscado,
                canales,
                |p| {
                    let pier = base + p * pier_9287::TAM;
                    let mut salida = Pier::default();
                    for g in 0..4 {
                        salida.pwr[g] = e.trozo(pier + pier_9287::PWR_PDG + g, 1).unwrap_or(&[]);
                        salida.vpd[g] = e.trozo(pier + pier_9287::VPD_PDG + g, 1).unwrap_or(&[]);
                    }
                    salida
                },
                ganancias,
                solape,
                true,
                None,
            );
            let mut pdadc = c.pdadc;
            if salto > 0 {
                let salto = (salto as usize).min(127);
                pdadc.copy_within(salto.., 0);
                let ultimo = pdadc[127 - salto];
                pdadc[128 - salto..].fill(ultimo);
            }
            // Solo la primera cadena lleva los cortes.
            if i == 0 {
                self.escribir_cortes(0, solape, &c.limites);
            }
            self.escribir_pdadc(d, &pdadc);
        }
    }
}
