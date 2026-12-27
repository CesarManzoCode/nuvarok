//! El reinicio completo: tablas iniciales, reloj de la banda base, retoques,
//! ajustes de la EEPROM y el orden en que se levanta cada parte.

use atheros_hal::acceso::sm;
use controlador::Fallo;

use crate::chip::{Chip, Gen, PHY_5212A, PHY_5212B, RAD_5112A, Radio, SREV_2417, SREV_5211, phy};
use crate::eeprom::{MODO_A, MODO_B, MODO_G, V4_0, V4_1, V5_1};
use crate::regs as r;
use crate::tablas as t;

/// Las colas DCU cuyo número de secuencia se conserva.
const COLAS_SECUENCIA: u32 = 10;

impl Chip {
    fn escribir_por_modo(&mut self, tabla: &[(u16, [u32; 3])], modo: usize) {
        for &(reg, v) in tabla {
            self.r.escribir(u32::from(reg), v[modo]);
        }
    }

    fn escribir_tabla(&mut self, tabla: &[(u16, u32, bool)]) {
        for &(reg, v, leer) in tabla {
            if leer {
                self.r.leer(u32::from(reg));
            } else {
                self.r.escribir(u32::from(reg), v);
            }
        }
    }

    fn valores_iniciales(&mut self, modo: usize) {
        match self.ver {
            Gen::Ar5210 => self.escribir_tabla(t::AR5210_INI),
            Gen::Ar5211 => {
                self.escribir_por_modo(t::AR5211_INI_MODE, modo);
                self.escribir_tabla(t::AR5211_INI);
                self.escribir_tabla(t::RF5111_INI_BBGAIN);
            }
            Gen::Ar5212 => {
                self.escribir_por_modo(t::AR5212_INI_MODE_START, modo);
                self.escribir_tabla(t::AR5212_INI_COMMON_START);
                match self.radio {
                    Radio::Rf5111 => {
                        self.escribir_por_modo(t::RF5111_INI_MODE_END, modo);
                        self.escribir_tabla(t::RF5111_INI_COMMON_END);
                        self.escribir_tabla(t::RF5111_INI_BBGAIN);
                        return;
                    }
                    // El AR5212 no tiene radio RF5110.
                    Radio::Rf5110 | Radio::Rf5112 => {
                        self.escribir_por_modo(t::RF5112_INI_MODE_END, modo);
                        self.escribir_tabla(t::RF5112_INI_COMMON_END);
                    }
                    Radio::Rf5413 => {
                        self.escribir_por_modo(t::RF5413_INI_MODE_END, modo);
                        self.escribir_tabla(t::RF5413_INI_COMMON_END);
                    }
                    Radio::Rf2316 | Radio::Rf2413 => {
                        self.escribir_por_modo(t::RF2413_INI_MODE_END, modo);
                        self.escribir_tabla(t::RF2413_INI_COMMON_END);
                        if self.radio == Radio::Rf2316 {
                            self.r.escribir(r::PHY_AGC, 0x0000_4000);
                            self.r.escribir(0xa274, 0x081b_7caa);
                        }
                    }
                    Radio::Rf2317 => {
                        self.escribir_por_modo(t::RF2413_INI_MODE_END, modo);
                        self.escribir_tabla(t::RF2425_INI_COMMON_END);
                        self.r.escribir(r::PHY_GAIN, 0x0018_0a65);
                        self.r.escribir(r::PHY_AGC, 0x0000_4000);
                        self.r.fijar_campo(r::PHY_TPC_RG5, r::PHY_TPC_RG5_PD_GAIN_OVERLAP, 0xa);
                        self.r.escribir(0x8140, 0x8000_00a8);
                        self.r.escribir(0x9958, 0x0000_00ff);
                    }
                    Radio::Rf2425 => {
                        self.escribir_por_modo(t::RF2425_INI_MODE_END, modo);
                        self.escribir_tabla(t::RF2425_INI_COMMON_END);
                    }
                }
                self.escribir_tabla(t::RF5112_INI_BBGAIN);
            }
        }
    }

    /// El reloj de sueño desde el de 32 MHz. No se usa el cristal de 32 kHz.
    fn reloj_de_sueno(&mut self) {
        let es_2417 = self.mac_version() == SREV_2417 >> 4;
        self.r.quitar(r::PCICFG, r::PCICFG_SLEEP_CLOCK_EN);
        self.r.fijar_campo(r::PCICFG, r::PCICFG_SLEEP_CLOCK_RATE, 0);
        self.r.escribir(r::PHY_SCR, 0x1f);
        self.r.escribir(r::PHY_SLMT, r::PHY_SLMT_32MHZ);
        let scal = if es_2417 {
            r::PHY_SCAL_32MHZ_2417
        } else if self.ee.hb63 {
            r::PHY_SCAL_32MHZ_HB63
        } else {
            r::PHY_SCAL_32MHZ
        };
        self.r.escribir(r::PHY_SCAL, scal);
        self.r.escribir(r::PHY_SCLOCK, r::PHY_SCLOCK_32MHZ);
        self.r.escribir(r::PHY_SDELAY, r::PHY_SDELAY_32MHZ);
        let corto = es_2417 || matches!(self.radio, Radio::Rf5112 | Radio::Rf5413 | Radio::Rf2316);
        self.r.escribir(r::PHY_SPENDING, if corto { 0x14 } else { 0x18 });
        self.r.fijar_campo(r::TSF_PARM, r::TSF_PARM_INC, 1);
        // Aquí el original deja fuera al RF2413, a diferencia de `reloj_base`.
        let de_40 = matches!(self.radio, Radio::Rf5112 | Radio::Rf5413 | Radio::Rf2316 | Radio::Rf2317);
        self.r.fijar_campo(r::USEC_5211, r::USEC_32, if de_40 { 39 } else { 31 });
    }

    /// El reloj de la MAC según el modo, y las latencias de la banda base.
    fn reloj_base(&mut self, modo: usize) {
        let reloj: u32 = match modo {
            MODO_A => 40,
            MODO_B => 22,
            _ => 44,
        };
        self.reloj = reloj;
        let usec = sm(reloj - 1, r::USEC_1);
        if self.ver != Gen::Ar5210 {
            self.r.fijar_campo(r::DCU_GBL_IFS_MISC, r::DCU_GBL_IFS_MISC_USEC_DUR, reloj);
        }
        let de_40 = matches!(
            self.radio,
            Radio::Rf5112 | Radio::Rf2413 | Radio::Rf5413 | Radio::Rf2316 | Radio::Rf2317
        );
        let sclock = sm(if de_40 { 39 } else { 31 }, r::USEC_32);
        let previo = self.r.leer(r::USEC_5211);
        let mut tx = atheros_hal::acceso::campo(previo, r::USEC_TX_LATENCY_5211);
        let mut rx = atheros_hal::acceso::campo(previo, r::USEC_RX_LATENCY_5211);
        if self.ver == Gen::Ar5210 {
            tx = r::INIT_TX_LATENCY_5210;
            rx = r::INIT_RX_LATENCY_5210;
        }
        // Como en el original, las latencias solo se recolocan en los campos
        // del AR5210 y el AR5311; en los demás quedan sin desplazar.
        if self.srev < SREV_5211 {
            tx = sm(tx, r::USEC_TX_LATENCY_5210);
            rx = sm(rx, r::USEC_RX_LATENCY_5210);
        }
        let reg = self.por_gen(r::USEC_5210, r::USEC_5211);
        self.r.escribir(reg, usec | sclock | tx | rx);
        if self.radio == Radio::Rf5112 {
            self.r.fijar_campo(r::PHY_RF_CTL2, r::PHY_RF_CTL2_TXF2TXD_START, r::INIT_TXF2TXD_START_DEFAULT);
        }
    }

    fn retocar(&mut self, mhz: u16) {
        if self.ver == Gen::Ar5212 && self.phy_rev >= PHY_5212A {
            self.r.escribir(
                r::PHY_ADC_CTL,
                sm(2, r::PHY_ADC_CTL_INBUFGAIN_OFF)
                    | sm(2, r::PHY_ADC_CTL_INBUFGAIN_ON)
                    | r::PHY_ADC_CTL_PWD_DAC_OFF
                    | r::PHY_ADC_CTL_PWD_ADC_OFF,
            );
            self.r.quitar(r::PHY_DAG_CCK_CTL, r::PHY_DAG_CCK_CTL_EN_RSSI_THR);
            self.r.fijar_campo(r::PHY_DAG_CCK_CTL, r::PHY_DAG_CCK_CTL_RSSI_THR, 2);
            self.r.escribir(r::SEQ_MASK, 0x0000_000f);
        }
        if self.phy_rev >= PHY_5212B {
            self.r.escribir(r::PHY_BLUETOOTH, 0);
        }
        if self.phy_rev > PHY_5212B {
            self.r.quitar(r::TXCFG, r::TXCFG_DCU_DBL_BUF_DIS);
        }
        if matches!(self.radio, Radio::Rf5413 | Radio::Rf2317) || self.mac_version() == SREV_2417 >> 4 {
            let rapido = u32::from(mhz != 2462 && mhz != 2467);
            if self.r.leer(r::PHY_FAST_ADC) != rapido {
                self.r.escribir(r::PHY_FAST_ADC, rapido);
            }
        }
        if self.radio == Radio::Rf5112 && self.radio_5 < RAD_5112A {
            self.r.escribir(r::PHY_CCKTXCTL, r::PHY_CCKTXCTL_WORLD);
            self.r.escribir(r::PHY_FRAME_CTL_5211, if mhz >= 4000 { 0xffb8_1020 } else { 0xffb8_0d20 });
        }
        if self.srev < SREV_5211 {
            self.r.escribir(r::QCUDCU_CLKGT, 0);
            self.r.escribir(r::PHY_SCAL, r::PHY_SCAL_32MHZ_5311);
            self.r.poner(r::DIAG_SW_5211, r::DIAG_SW_ECO_ENABLE);
        }
        if self.ver == Gen::Ar5210 {
            self.r.escribir(r::PHY_FRAME_CTL_5210, r::PHY_FRAME_CTL_INI | 0x1020);
        }
    }

    /// Si el canal cae cerca de un armónico del reloj de referencia.
    fn canal_con_espurias(&self, mhz: u16) -> bool {
        let reloj: u16 = if matches!(self.radio, Radio::Rf5112 | Radio::Rf5413 | Radio::Rf2413)
            || self.mac_version() == SREV_2417 >> 4
        {
            40
        } else {
            32
        };
        let resto = mhz % reloj;
        resto != 0 && !(10..=22).contains(&resto)
    }

    fn ajustes_de_eeprom(&mut self, mhz: u16, modo: usize) {
        if self.ver == Gen::Ar5210 {
            return;
        }
        let delta = if mhz == 2484 {
            (self.ee.cck_ofdm_power_delta - i16::from(self.ee.scaled_cck_delta)) * 2 / 10
        } else {
            self.ee.cck_ofdm_power_delta * 2 / 10
        };
        if self.phy_rev >= PHY_5212A {
            let v = if modo == MODO_G {
                sm((-i32::from(self.ee.cck_ofdm_gain_delta)) as u32, r::PHY_TX_PWR_ADJ_CCK_GAIN_DELTA)
                    | sm((-i32::from(delta)) as u32, r::PHY_TX_PWR_ADJ_CCK_PCDAC_INDEX)
            } else {
                0
            };
            self.r.escribir(r::PHY_TX_PWR_ADJ, v);
        } else {
            self.pot.cck_pwr_delta = delta;
            self.pot.cck_gainf_delta = i16::from(self.ee.cck_ofdm_gain_delta);
        }
        self.conmutador_de_antena(modo);
        let m = self.ee.modos[modo];
        self.r.escribir(r::PHY_NFTHRES, (m.ruido_umbral as u32 & r::PHY_NF_M) | 1 << 9);
        self.r.fijar_campo(r::PHY_SETTLING, r::PHY_SETTLING_SWITCH, u32::from(m.switch_settling));
        self.r.fijar_campo(r::PHY_GAIN, r::PHY_GAIN_TXRX_ATTEN, u32::from(m.atn_tx_rx));
        self.r.fijar_campo(r::PHY_DESIRED_SIZE, r::PHY_DESIRED_SIZE_ADC, m.adc_desired_size as u32);
        self.r.fijar_campo(r::PHY_DESIRED_SIZE, r::PHY_DESIRED_SIZE_PGA, u32::from(m.pga_desired_size));
        if self.ee.version >= V4_1 {
            self.r.fijar_campo(r::PHY_GAIN_2GHZ, r::PHY_GAIN_2GHZ_MARGIN_TXRX, u32::from(m.margen_tx_rx));
        }
        let (xpa, frm) = (u32::from(m.tx_end2xpa), u32::from(m.tx_frm2xpa));
        self.r.escribir(r::PHY_RF_CTL4, xpa << 24 | xpa << 16 | frm << 8 | frm);
        self.r.fijar_campo(r::PHY_RF_CTL3, r::PHY_RF_CTL3_TXE2XLNA_ON, u32::from(m.tx_end2xlna));
        self.r.fijar_campo(r::PHY_NF, r::PHY_NF_THRESH62, u32::from(m.thr_62));
        let falso = if self.canal_con_espurias(mhz) { u32::from(m.false_detect) } else { 0 };
        self.r.fijar_campo(r::PHY_OFDM_SELFCORR, r::PHY_OFDM_SELFCORR_CYPWR_THR1, r::INIT_CYCRSSI_THR1 + falso);
        if self.ee.version >= V4_0 {
            self.r.fijar_campo(r::PHY_IQ, r::PHY_IQ_CORR_Q_I_COFF, u32::from(m.i_cal));
            self.r.fijar_campo(r::PHY_IQ, r::PHY_IQ_CORR_Q_Q_COFF, u32::from(m.q_cal));
            self.r.poner(r::PHY_IQ, r::PHY_IQ_CORR_ENABLE);
        }
        if self.ee.version >= V5_1 {
            self.r.escribir(r::PHY_HEAVY_CLIP_ENABLE, 0);
        }
    }

    /// Reinicia el chip entero y lo deja en el canal `mhz`, con las colas y
    /// el DMA listos y sin recibir todavía.
    pub fn reiniciar(&mut self, mhz: u16) -> Result<(), Fallo> {
        let modo = self.modo_de(mhz);
        if self.ver == Gen::Ar5212 {
            self.reloj_de_sueno();
        }
        let mut secuencias = [0u32; COLAS_SECUENCIA as usize];
        let cuantas = if self.srev < SREV_5211 { COLAS_SECUENCIA } else { 1 };
        let mut tsf = None;
        if self.ver != Gen::Ar5210 {
            for q in 0..cuantas {
                secuencias[q as usize] = self.r.leer(r::DCU_SEQNUM_BASE + (q << 2));
            }
            if self.ver == Gen::Ar5211 {
                tsf = Some((self.r.leer(r::TSF_U32_5211), self.r.leer(r::TSF_L32_5211)));
            }
        }
        let luz = self.r.leer(r::PCICFG) & r::PCICFG_LEDSTATE;
        let (gpiocr, gpiodo) = (self.r.leer(r::GPIOCR), self.r.leer(r::GPIODO));
        if self.ver == Gen::Ar5212 && matches!(self.radio, Radio::Rf5111 | Radio::Rf5112) {
            self.calibrar_ganancia();
        }
        self.despertar(Some((mhz, modo)))?;
        let desplazamiento = if self.srev >= SREV_5211 { r::PHY_SHIFT_5GHZ } else { r::PHY_SHIFT_5GHZ | 0x40 };
        self.r.escribir(phy(0), desplazamiento);
        self.valores_iniciales(modo);
        self.reloj_base(modo);
        self.retocar(mhz);
        self.ajustes_de_eeprom(mhz, modo);
        if self.ver != Gen::Ar5210 {
            for q in 0..cuantas {
                self.r.escribir(r::DCU_SEQNUM_BASE + (q << 2), secuencias[q as usize]);
            }
            if let Some((alto, bajo)) = tsf {
                self.r.escribir(r::TSF_U32_5211, alto);
                self.r.escribir(r::TSF_L32_5211, bajo);
            }
        }
        self.r.poner(r::PCICFG, luz);
        self.r.escribir(r::GPIOCR, gpiocr);
        self.r.escribir(r::GPIODO, gpiodo);
        self.pcu_iniciar();
        self.phy_iniciar(mhz, modo)?;
        self.colas_iniciar();
        self.dma_iniciar();
        let baliza = self.por_gen(r::BEACON_5210, r::BEACON_5211);
        self.r.quitar(baliza, r::BEACON_ENABLE);
        self.reiniciar_tsf();
        self.r.comprobar()
    }
}
