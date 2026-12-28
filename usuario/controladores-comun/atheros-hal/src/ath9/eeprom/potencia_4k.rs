//! AR9285 y AR9271: una cadena, solo 2,4 GHz, EEPROM de 4k.

use super::comun::{Pier, curvas};
use super::mapa::{cuatro_k as k, modal_4k as m, base_4k, pier_4k};
use super::potencia::{Fuente, codigo};
use crate::acceso::sm;
use crate::ath9::Ath9;
use crate::ath9::regs::{p2, r};
use crate::canal::CanalAth;

impl Ath9 {
    pub(super) fn placa_4k(&mut self, canal: CanalAth) {
        let md = k::MODAL_HEADER;
        let rev = self.eep.d.revision;
        let e = |ah: &Ath9, c: usize| u32::from(ah.eep.u8(md + c));
        let comun = self.eep.u32(md + m::ANT_CTRL_COMMON);
        self.r.escribir(p2::AR_PHY_SWITCH_COM, comun);

        let cadena = self.eep.u32(md + m::ANT_CTRL_CHAIN);
        self.r.escribir(p2::AR_PHY_SWITCH_CHAIN_0, cadena);
        let iq = sm(e(self, m::IQ_CAL_I_CH), p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF)
            | sm(e(self, m::IQ_CAL_Q_CH), p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF);
        let mascara = p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF | p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF;
        self.r.cambiar(p2::AR_PHY_TIMING_CTRL4, mascara, iq);
        let mut atenuacion = 23;
        if rev >= 3 {
            atenuacion = e(self, m::TX_RX_ATTEN_CH);
            let (bm, ba) = (e(self, m::BSW_MARGIN), e(self, m::BSW_ATTEN));
            let (xm, xa) = (e(self, m::XATTEN2_MARGIN), e(self, m::XATTEN2_DB));
            for d in [0, 0x1000] {
                let reg = p2::AR_PHY_GAIN_2GHZ + d;
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN1_MARGIN, bm);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN1_DB, ba);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN2_MARGIN, xm);
                self.r.fijar_campo(reg, p2::AR_PHY_GAIN_2GHZ_XATTEN2_DB, xa);
            }
        }
        let margen = e(self, m::RX_TX_MARGIN_CH);
        for d in [0, 0x1000] {
            self.r.fijar_campo(p2::AR_PHY_RXGAIN + d, p2::AR9280_PHY_RXGAIN_TXRX_ATTEN, atenuacion);
            self.r.fijar_campo(p2::AR_PHY_RXGAIN + d, p2::AR9280_PHY_RXGAIN_TXRX_MARGIN, margen);
        }

        let version = self.eep.u8(md + m::VERSION);
        if version >= 3 {
            self.diversidad_4k();
        }
        self.salida_4k(version);

        let asentado = e(self, m::SWITCH_SETTLING);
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
        if rev >= 2 {
            let (datos, pa) = (e(self, m::TX_FRAME_TO_DATA_START), e(self, m::TX_FRAME_TO_PA_ON));
            self.r.fijar_campo(p2::AR_PHY_RF_CTL2, p2::AR_PHY_TX_END_DATA_START, datos);
            self.r.fijar_campo(p2::AR_PHY_RF_CTL2, p2::AR_PHY_TX_END_PA_ON, pa);
        }
        if rev >= 3 && canal.es_40() {
            let lento = e(self, m::SW_SETTLE_HT40);
            self.r.fijar_campo(p2::AR_PHY_SETTLING, p2::AR_PHY_SETTLING_SWITCH, lento);
        }

        let escala = e(self, m::BB_SCALE_SMRT_ANTENNA) & 0x1f;
        if self.eep.u8(base_4k::TX_GAIN_TYPE) == 0 && escala != 0 {
            // El mismo valor repetido en cada grupo de 5 bits de la mascara.
            let repetir = |bits: &[u32]| bits.iter().fold((0u32, 0u32), |(v, m), &b| (v | escala << b, m | 0x1f << b));
            let (valor, limpiar) = repetir(&[0, 5, 10, 15, 20, 25]);
            self.r.cambiar(p2::AR_PHY_TX_PWRCTRL8, limpiar, valor);
            self.r.cambiar(p2::AR_PHY_TX_PWRCTRL10, limpiar, valor);
            self.r.cambiar(p2::AR_PHY_CH0_TX_PWRCTRL12, limpiar, valor);
            let (valor, limpiar) = repetir(&[0, 5, 15]);
            self.r.cambiar(p2::AR_PHY_TX_PWRCTRL9, limpiar, valor);
            let (valor, limpiar) = repetir(&[0, 5]);
            self.r.cambiar(p2::AR_PHY_CH0_TX_PWRCTRL11, limpiar, valor);
            self.r.cambiar(p2::AR_PHY_CH0_TX_PWRCTRL13, limpiar, valor);
        }
    }

    /// La diversidad de antena que describe la EEPROM del AR9285.
    fn diversidad_4k(&mut self) {
        let md = k::MODAL_HEADER;
        let uno = u32::from(self.eep.u8(md + m::ANTDIV_CTL1) >> 4);
        let dos = u32::from(self.eep.u8(md + m::ANTDIV_CTL2) >> 4);
        let reg = p2::AR_PHY_MULTICHAIN_GAIN_CTL;
        let mut v = self.r.leer(reg) & !p2::AR_PHY_9285_ANT_DIV_CTL_ALL;
        v |= sm(uno, p2::AR_PHY_9285_ANT_DIV_CTL)
            | sm(dos, p2::AR_PHY_9285_ANT_DIV_ALT_LNACONF)
            | sm(dos >> 2, p2::AR_PHY_9285_ANT_DIV_MAIN_LNACONF)
            | sm(uno >> 1, p2::AR_PHY_9285_ANT_DIV_ALT_GAINTB)
            | sm(uno >> 2, p2::AR_PHY_9285_ANT_DIV_MAIN_GAINTB);
        self.r.escribir(reg, v);
        let cck = self.r.leer(p2::AR_PHY_CCK_DETECT) & !p2::AR_PHY_CCK_DETECT_BB_ENABLE_ANT_FAST_DIV;
        self.r.escribir(p2::AR_PHY_CCK_DETECT, cck | sm(uno >> 3, p2::AR_PHY_CCK_DETECT_BB_ENABLE_ANT_FAST_DIV));
    }

    /// Las corrientes de las etapas de salida (`ob`, `db1`, `db2`).
    fn salida_4k(&mut self, version: u8) {
        let md = k::MODAL_HEADER;
        let nibble = |c: usize, alto: bool| {
            let v = self.eep.u8(md + c);
            u32::from(if alto { v >> 4 } else { v & 0xf })
        };
        let mut ob = [
            nibble(m::OB_0, false),
            nibble(m::OB_1, true),
            nibble(m::OB_2, false),
            nibble(m::OB_3, true),
            nibble(m::OB_4, false),
        ];
        let mut db1 = [
            nibble(m::DB1_0, false),
            nibble(m::DB1_1, true),
            nibble(m::DB1_2, false),
            nibble(m::DB1_3, true),
            nibble(m::DB1_4, false),
        ];
        let mut db2 = [
            nibble(m::DB2_0, false),
            nibble(m::DB2_1, true),
            nibble(m::DB2_2, false),
            nibble(m::DB2_3, true),
            nibble(m::DB2_4, false),
        ];
        match version {
            0 => {
                ob = [ob[0]; 5];
                db2 = [db1[0]; 5];
                db1 = [db1[0]; 5];
            }
            1 => {
                ob = [ob[0], ob[1], ob[1], ob[1], ob[1]];
                db1 = [db1[0], db1[1], db1[1], db1[1], db1[1]];
                db2 = [db2[0], db2[1], db2[1], db2[1], db2[1]];
            }
            _ => {}
        }
        let (g3, g4) = (r::AR9285_AN_RF2G3, r::AR9285_AN_RF2G4);
        if self.v.es_9271() {
            self.analogico(g3, r::AR9271_AN_RF2G3_OB_CCK, ob[0]);
            self.analogico(g3, r::AR9271_AN_RF2G3_OB_PSK, ob[1]);
            self.analogico(g3, r::AR9271_AN_RF2G3_OB_QAM, ob[2]);
            self.analogico(g3, r::AR9271_AN_RF2G3_DB_1, db1[0]);
            self.analogico(g4, r::AR9271_AN_RF2G4_DB_2, db2[0]);
            return;
        }
        for (mascara, v) in [
            (r::AR9285_AN_RF2G3_OB_0, ob[0]),
            (r::AR9285_AN_RF2G3_OB_1, ob[1]),
            (r::AR9285_AN_RF2G3_OB_2, ob[2]),
            (r::AR9285_AN_RF2G3_OB_3, ob[3]),
            (r::AR9285_AN_RF2G3_OB_4, ob[4]),
            (r::AR9285_AN_RF2G3_DB1_0, db1[0]),
            (r::AR9285_AN_RF2G3_DB1_1, db1[1]),
            (r::AR9285_AN_RF2G3_DB1_2, db1[2]),
        ] {
            self.analogico(g3, mascara, v);
        }
        for (mascara, v) in [
            (r::AR9285_AN_RF2G4_DB1_3, db1[3]),
            (r::AR9285_AN_RF2G4_DB1_4, db1[4]),
            (r::AR9285_AN_RF2G4_DB2_0, db2[0]),
            (r::AR9285_AN_RF2G4_DB2_1, db2[1]),
            (r::AR9285_AN_RF2G4_DB2_2, db2[2]),
            (r::AR9285_AN_RF2G4_DB2_3, db2[3]),
            (r::AR9285_AN_RF2G4_DB2_4, db2[4]),
        ] {
            self.analogico(g4, mascara, v);
        }
    }

    pub(super) fn potencia_4k(&mut self, canal: CanalAth) {
        if canal.es_5g() {
            return;
        }
        let fuente = Fuente {
            cck: (k::CAL_TARGET_POWER_CCK, 3),
            ofdm: (k::CAL_TARGET_POWER2_G, 3),
            ht20: (k::CAL_TARGET_POWER2_GHT20, 3),
            ht40: (k::CAL_TARGET_POWER2_GHT40, 3),
            ctl_indices: (k::CTL_INDEX, 12),
            ctl_datos: k::CTL_DATA,
            ctl_cadenas: 1,
            ctl_bordes: 4,
        };
        let tasas = self.tasas_clasicas(canal, &fuente);
        let md = k::MODAL_HEADER;
        let rev = self.eep.d.revision;

        let mascara = self.eep.u8(md + m::XPD_GAIN);
        let de_eeprom = (rev >= 2).then(|| self.eep.u8(md + m::PD_GAIN_OVERLAP));
        let solape = self.solape_detector(de_eeprom);
        let ganancias = self.poner_ganancias_detector(mascara, 2, false);
        if self.eep.d.tx & 1 != 0 {
            let e = &self.eep;
            let canales = e.trozo(k::CAL_FREQ_PIER2_G, 3).unwrap_or(&[]);
            let c = curvas(
                codigo(canal.centro(), true),
                canales,
                |p| {
                    let pier = k::CAL_PIER_DATA2_G + p * pier_4k::TAM;
                    let mut salida = Pier::default();
                    for g in 0..2 {
                        salida.pwr[g] = e.trozo(pier + pier_4k::PWR_PDG + 5 * g, 5).unwrap_or(&[]);
                        salida.vpd[g] = e.trozo(pier + pier_4k::VPD_PDG + 5 * g, 5).unwrap_or(&[]);
                    }
                    salida
                },
                ganancias,
                solape,
                true,
                Some(58),
            );
            self.escribir_cortes(0, solape, &c.limites);
            self.escribir_pdadc(0, &c.pdadc);
        }
        let extra = if rev >= 2 { self.eep.u8(md + m::HT40_POWER_INC_FOR_PDADC) } else { 2 };
        self.escribir_tasas(canal, &tasas, -5, extra, 0);
    }
}
