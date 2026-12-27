//! La unidad de protocolo de la MAC: modo, direcciones, filtro de recepción,
//! reloj TSF, temporizadores de baliza, duraciones y espacios entre tramas
//! (I-096).

use atheros_hal::acceso::sm;
use controlador::familias::wifi::{Modo, TASAS_LEGADAS};

use crate::chip::{Chip, Gen, SREV_2413};
use crate::regs as r;

/// El código con que el chip nombra cada velocidad legada, en el orden de
/// `TASAS_LEGADAS`. A las CCK de preámbulo corto se les suma `PREAMBULO_CORTO`.
pub const CODIGOS: [u8; 12] = [0x1b, 0x1a, 0x19, 0x18, 0x0b, 0x0f, 0x0a, 0x0e, 0x09, 0x0d, 0x08, 0x0c];
pub const PREAMBULO_CORTO: u8 = 0x04;
/// La velocidad con que se contesta a cada una.
const DE_ACUSE: [usize; 12] = [0, 1, 1, 1, 4, 4, 6, 6, 8, 8, 8, 8];

#[derive(Default)]
pub struct EstadoPcu {
    /// Sin modo, se está como estación.
    pub modo: Option<Modo>,
    pub mac: [u8; 6],
    pub mascara_bssid: [u8; 6],
    pub bssid: [u8; 6],
    pub aid: u16,
    pub ranura_corta: bool,
}

/// Microsegundos que dura en el aire una trama de `largo` octetos (con FCS),
/// incluido el SIFS que la precede.
pub fn duracion(tasa: usize, largo: u32, corto: bool) -> u32 {
    let x100k = u32::from(TASAS_LEGADAS[tasa.min(11)]);
    let bits = 8 * largo;
    if tasa < 4 {
        10 + if corto { 96 } else { 192 } + (bits * 10).div_ceil(x100k)
    } else {
        16 + 20 + 4 * ((16 + bits + 6) * 10).div_ceil(4 * x100k)
    }
}

fn le32(m: [u8; 6]) -> u32 {
    u32::from_le_bytes([m[0], m[1], m[2], m[3]])
}

fn le16(m: [u8; 6]) -> u32 {
    u32::from(u16::from_le_bytes([m[4], m[5]]))
}

impl Chip {
    /// Escribe la dirección propia y el modo.
    pub fn escribir_modo(&mut self) {
        let es_5210 = self.ver == Gen::Ar5210;
        let mut v = self.r.leer(r::STA_ID1) & 0xffff_0000;
        v &= !(r::STA_ID1_ADHOC
            | r::STA_ID1_AP
            | r::STA_ID1_KEYSRCH_MODE
            | if es_5210 { r::STA_ID1_PWR_SV | r::STA_ID1_NO_PSPOLL } else { 0 });
        let si_5210 = |b: u32| if es_5210 { b } else { 0 };
        match self.pcu.modo {
            Some(Modo::PuntoAcceso) => {
                v |= r::STA_ID1_AP | r::STA_ID1_KEYSRCH_MODE | si_5210(r::STA_ID1_NO_PSPOLL);
                if !es_5210 {
                    self.r.quitar(r::CFG, r::CFG_IBSS);
                }
            }
            Some(Modo::Monitor) => v |= r::STA_ID1_KEYSRCH_MODE | si_5210(r::STA_ID1_NO_PSPOLL),
            _ => {
                v |= r::STA_ID1_KEYSRCH_MODE | si_5210(r::STA_ID1_PWR_SV | r::STA_ID1_NO_PSPOLL);
            }
        }
        let mac = self.pcu.mac;
        self.r.escribir(r::STA_ID0, le32(mac));
        self.r.escribir(r::STA_ID1, v | le16(mac));
        if es_5210 {
            let punto = self.pcu.modo == Some(Modo::PuntoAcceso);
            self.r.escribir(r::BCR, if punto { r::BCR_AP } else { 0 });
        }
    }

    /// Escribe la BSSID a la que se pertenece y la máscara de las propias.
    pub fn escribir_bssid(&mut self) {
        if self.ver == Gen::Ar5212 {
            let m = self.pcu.mascara_bssid;
            self.r.escribir(r::AR_BSSMSKL, le32(m));
            self.r.escribir(r::AR_BSSMSKU, le16(m));
        }
        let (b, aid) = (self.pcu.bssid, self.pcu.aid);
        self.r.escribir(r::BSS_ID0, le32(b));
        self.r.escribir(r::BSS_ID1, le16(b) | u32::from(aid & 0x3fff) << r::BSS_ID1_AID_S);
        if aid != 0 {
            let baliza = self.por_gen(r::BEACON_5210, r::BEACON_5211);
            self.r.fijar_campo(baliza, r::BEACON_TIM, 0);
        }
    }

    fn escribir_duraciones(&mut self) {
        for i in 0..TASAS_LEGADAS.len() {
            let acuse = DE_ACUSE[i];
            let codigo = u32::from(CODIGOS[acuse]);
            let reg = r::RATE_DUR_BASE + (codigo << 2);
            // Un acuse mide 14 octetos con su FCS.
            self.r.escribir(reg, duracion(acuse, 14, false));
            if (1..4).contains(&acuse) {
                self.r.escribir(reg + (u32::from(PREAMBULO_CORTO) << 2), duracion(acuse, 14, true));
            }
        }
    }

    pub fn pcu_iniciar(&mut self) {
        self.escribir_bssid();
        self.escribir_modo();
        if self.ver == Gen::Ar5212 {
            self.escribir_duraciones();
        }
        self.r.escribir(r::RSSI_THR, 129 | 7 << r::RSSI_THR_BMISS_S);
        if self.srev >= SREV_2413 {
            self.r.escribir(r::MIC_QOS_CTL, 0x0001_00aa);
            self.r.escribir(r::MIC_QOS_SEL, 0x0000_3210);
        }
        if self.ver == Gen::Ar5212 {
            self.r.escribir(
                r::QOS_NOACK,
                sm(2, r::QOS_NOACK_2BIT_VALUES) | sm(5, r::QOS_NOACK_BIT_OFFSET),
            );
            self.r.quitar(r::STA_ID1, r::STA_ID1_BASE_RATE_11B | r::STA_ID1_ACKCTS_6MB);
        }
    }

    /// Los espacios entre tramas comunes a todas las colas.
    pub fn espacios_entre_tramas(&mut self) {
        let mhz = self.banda_base.canal;
        let en_b = self.banda_base.modo == crate::eeprom::MODO_B;
        let ranura: u32 = if en_b && !self.pcu.ranura_corta { 20 } else { 9 };
        let sifs: u32 = if mhz >= 4000 { 16 } else { 10 };
        let reloj = self.reloj;
        let lenta = if mhz >= 4000 { 4 } else { 0 };
        let eifs = duracion(lenta, 14, false) + sifs + 2 * ranura;
        let (ranura_c, sifs_c, eifs_c) = (ranura * reloj, (sifs - 2) * reloj, eifs * reloj);
        if self.ver == Gen::Ar5210 {
            self.r.escribir(r::SLOT_TIME, ranura_c);
            let difs = (sifs + 2 * ranura) * reloj;
            self.r.escribir(r::IFS0, difs << r::IFS0_DIFS_S | sifs_c);
            let pifs = (ranura + sifs) * reloj;
            self.r.escribir(r::IFS1, sm(pifs, r::IFS1_PIFS) | sm(eifs_c, r::IFS1_EIFS) | 1 << r::IFS1_CS_EN_S);
        } else {
            self.r.escribir(r::DCU_GBL_IFS_SLOT, ranura_c);
            self.r.escribir(r::DCU_GBL_IFS_EIFS, eifs_c);
            self.r.fijar_campo(r::DCU_GBL_IFS_MISC, r::DCU_GBL_IFS_MISC_SIFS_DUR_USEC, sifs);
            self.r.escribir(r::DCU_GBL_IFS_SIFS, sifs_c);
            // Los plazos de ACK y CTS: SIFS y una ranura.
            let plazo = (sifs + ranura) * reloj;
            self.r.fijar_campo(r::TIME_OUT, r::TIME_OUT_ACK, plazo.min(0x1fff));
            self.r.fijar_campo(r::TIME_OUT, r::TIME_OUT_CTS, plazo.min(0x1fff));
        }
    }

    pub fn leer_filtro(&mut self) -> u32 {
        let reg = self.por_gen(r::RX_FILTER_5210, r::RX_FILTER_5211);
        self.r.leer(reg)
    }

    /// Escribe el filtro. `errores_fisicos` pide las señales que no se
    /// decodifican y `radar` los pulsos.
    pub fn escribir_filtro(&mut self, mut bits: u32, radar: bool) {
        let mut fisicos = 0;
        if radar {
            match self.ver {
                Gen::Ar5212 => {
                    fisicos = r::PHY_ERR_FIL_RADAR;
                    bits |= r::RX_FILTER_RADARERR_5212;
                }
                Gen::Ar5211 => bits |= r::RX_FILTER_RADARERR_5211,
                Gen::Ar5210 => bits |= r::RX_FILTER_PROM,
            }
        }
        if fisicos != 0 {
            self.r.poner(r::RXCFG, r::RXCFG_ZLFDMA);
        } else {
            self.r.quitar(r::RXCFG, r::RXCFG_ZLFDMA);
        }
        let reg = self.por_gen(r::RX_FILTER_5210, r::RX_FILTER_5211);
        self.r.escribir(reg, bits & if self.ver == Gen::Ar5212 { 0x3ff } else { 0xff });
        if self.ver == Gen::Ar5212 {
            self.r.escribir(r::PHY_ERR_FIL, fisicos);
        }
    }

    /// El filtro de difusión por grupos; se dejan pasar todos.
    pub fn abrir_grupos(&mut self) {
        let a = self.por_gen(r::MCAST_FILTER0_5210, r::MCAST_FILTER0_5211);
        let b = self.por_gen(r::MCAST_FILTER1_5210, r::MCAST_FILTER1_5211);
        self.r.escribir(a, u32::MAX);
        self.r.escribir(b, u32::MAX);
    }

    pub fn fijar_recepcion_pcu(&mut self, recibir: bool) {
        let reg = self.por_gen(r::DIAG_SW_5210, r::DIAG_SW_5211);
        let bit = self.por_gen(r::DIAG_SW_DIS_RX_5210, r::DIAG_SW_DIS_RX_5211);
        if recibir {
            self.r.quitar(reg, bit);
        } else {
            self.r.poner(reg, bit);
        }
    }

    pub fn tsf(&mut self) -> u64 {
        let alto = self.por_gen(r::TSF_U32_5210, r::TSF_U32_5211);
        let bajo = self.por_gen(r::TSF_L32_5210, r::TSF_L32_5211);
        let mut antes = self.r.leer(alto);
        for _ in 0..10 {
            let b = self.r.leer(bajo);
            let a = self.r.leer(alto);
            if a == antes {
                return u64::from(a) << 32 | u64::from(b);
            }
            antes = a;
        }
        u64::from(antes) << 32
    }

    pub fn reiniciar_tsf(&mut self) {
        let reg = self.por_gen(r::BEACON_5210, r::BEACON_5211);
        let v = self.r.leer(reg) | r::BEACON_RESET_TSF;
        // Se escribe dos veces: una sola no siempre entra.
        self.r.escribir(reg, v);
        self.r.escribir(reg, v);
    }

    /// Programa los temporizadores de baliza. `proxima` e `intervalo` en TU;
    /// como punto de acceso el TSF empieza de cero.
    pub fn temporizadores_de_baliza(&mut self, proxima: u32, intervalo: u32) {
        let punto = self.pcu.modo == Some(Modo::PuntoAcceso);
        let (t1, t2) = if punto {
            (proxima.wrapping_sub(2) << 3, proxima.wrapping_sub(10) << 3)
        } else if self.ver == Gen::Ar5210 {
            (u32::MAX, u32::MAX)
        } else {
            (0x0000_ffff, 0x0007_ffff)
        };
        if !punto {
            let pcf = self.por_gen(r::STA_ID1_PCF_5210, r::STA_ID1_PCF_5211);
            self.r.quitar(r::STA_ID1, pcf);
        }
        let regs = [
            self.por_gen(r::TIMER0_5210, r::TIMER0_5211),
            self.por_gen(r::TIMER1_5210, r::TIMER1_5211),
            self.por_gen(r::TIMER2_5210, r::TIMER2_5211),
            self.por_gen(r::TIMER3_5210, r::TIMER3_5211),
        ];
        if punto {
            self.r.escribir(regs[0], 0);
        }
        for (reg, v) in regs.into_iter().zip([proxima, t1, t2, proxima.wrapping_add(1)]) {
            self.r.escribir(reg, v);
        }
        if punto {
            self.reiniciar_tsf();
        }
        let baliza = self.por_gen(r::BEACON_5210, r::BEACON_5211);
        self.r.escribir(baliza, intervalo & r::BEACON_PERIOD | r::BEACON_ENABLE);
        let isr = self.por_gen(r::ISR, r::PISR);
        self.r.escribir(isr, r::ISR_BMISS);
        self.r.quitar(r::STA_ID1, r::STA_ID1_PWR_SV);
    }

    pub fn parar_balizas(&mut self) {
        let baliza = self.por_gen(r::BEACON_5210, r::BEACON_5211);
        self.r.quitar(baliza, r::BEACON_ENABLE);
    }

    /// Lee y suma los contadores de tramas de la MAC.
    pub fn contadores_mac(&mut self) -> [u32; 4] {
        [
            (r::ACK_FAIL_5210, r::ACK_FAIL_5211),
            (r::RTS_FAIL_5210, r::RTS_FAIL_5211),
            (r::RTS_OK_5210, r::RTS_OK_5211),
            (r::FCS_FAIL_5210, r::FCS_FAIL_5211),
        ]
        .map(|(a, b)| {
            let reg = self.por_gen(a, b);
            self.r.leer(reg)
        })
    }
}
