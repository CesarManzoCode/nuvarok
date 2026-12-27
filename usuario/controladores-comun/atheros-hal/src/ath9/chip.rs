//! Energía, reinicio del MAC y la banda base, PLL y el reinicio entero con el
//! que se fija un canal.

use alloc::format;

use biblioteca::tiempo::Instante;

use controlador::espera;
use controlador::{Causa, Fallo};

use super::regs::{p2, p3, r};
use super::{Ath9, ModoMac};
use crate::canal::CanalAth;

const PLAZO_US: u64 = 100_000;
const PLAZO_ENCENDIDO_US: u64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Energia {
    Desconocida,
    Despierto,
    /// Duerme y despierta solo para las balizas.
    Red,
    Dormido,
}

/// Cómo se reinicia el MAC.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reset {
    Templado,
    Frio,
}

impl Ath9 {
    fn reinicio_rtc(&mut self, tipo: Reset) -> Result<(), Fallo> {
        let v = self.v;
        if v.es_9003() {
            self.r.escribir(r::AR_WA, self.wa);
            self.r.pausa_us(10);
        }
        self.r.escribir(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN | r::AR_RTC_FORCE_WAKE_ON_INT);
        // Un acceso colgado en la interfaz del equipo se limpia reiniciándola.
        let colgado = self.r.leer(r::AR_INTR_SYNC_CAUSE)
            & (r::AR_INTR_SYNC_LOCAL_TIMEOUT | r::AR_INTR_SYNC_RADM_CPL_TIMEOUT);
        if colgado != 0 {
            self.r.escribir(r::AR_INTR_SYNC_ENABLE, 0);
            self.r.escribir(r::AR_RC, if v.es_9003() { r::AR_RC_HOSTIF } else { r::AR_RC_HOSTIF | r::AR_RC_AHB });
        } else if !v.es_9003() {
            self.r.escribir(r::AR_RC, r::AR_RC_AHB);
        }
        let mut bits = r::AR_RTC_RC_MAC_WARM;
        if tipo == Reset::Frio {
            bits |= r::AR_RTC_RC_MAC_COLD;
        }
        if v.es_9380() || v.es_9580() {
            self.r.poner(r::AR_CFG, r::AR_CFG_HALT_REQ);
            let _ = self.r.esperar("parada del MAC", r::AR_CFG, r::AR_CFG_HALT_ACK, r::AR_CFG_HALT_ACK, 20 * PLAZO_US);
            self.r.quitar(r::AR_CFG, r::AR_CFG_HALT_REQ);
        }
        self.r.escribir(r::AR_RTC_RC, bits);
        self.r.pausa_us(if v.es_9003() { 50 } else { 100 });
        self.r.escribir(r::AR_RTC_RC, 0);
        self.r.esperar("el MAC sigue en reinicio", r::AR_RTC_RC, r::AR_RTC_RC_M, 0, PLAZO_US)?;
        self.r.escribir(r::AR_RC, 0);
        Ok(())
    }

    /// Reinicio desde apagado: el RTC se apaga y se vuelve a encender.
    pub(crate) fn reinicio_encendido(&mut self) -> Result<(), Fallo> {
        let v = self.v;
        if v.es_9003() {
            self.r.escribir(r::AR_WA, self.wa);
            self.r.pausa_us(10);
        }
        self.r.escribir(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN | r::AR_RTC_FORCE_WAKE_ON_INT);
        if !v.es_9003() {
            self.r.escribir(r::AR_RC, r::AR_RC_AHB);
        }
        self.r.escribir(r::AR_RTC_RESET, 0);
        self.r.pausa_us(2);
        if !v.es_9003() {
            self.r.escribir(r::AR_RC, 0);
        }
        self.r.escribir(r::AR_RTC_RESET, 1);
        self.r.esperar("el RTC no despierta", r::AR_RTC_STATUS, r::AR_RTC_STATUS_M, r::AR_RTC_STATUS_ON, PLAZO_US)?;
        self.reinicio_rtc(Reset::Templado)
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        if self.energia == Energia::Despierto {
            return Ok(());
        }
        let v = self.v;
        if v.es_9003() {
            self.r.escribir(r::AR_WA, self.wa);
            self.r.pausa_us(10);
        }
        if self.r.leer(r::AR_RTC_STATUS) & r::AR_RTC_STATUS_M == r::AR_RTC_STATUS_SHUTDOWN {
            self.reinicio_encendido()?;
            if !v.es_9003() {
                self.iniciar_pll(None);
            }
        }
        self.r.poner(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN);
        self.r.pausa_us(50);
        let bus = &mut self.r;
        let listo = espera::hasta(PLAZO_ENCENDIDO_US, || {
            let estado = bus.leer(r::AR_RTC_STATUS) & r::AR_RTC_STATUS_M;
            if estado != r::AR_RTC_STATUS_ON {
                bus.poner(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN);
            }
            estado == r::AR_RTC_STATUS_ON
        });
        self.r.comprobar()?;
        if !listo {
            let estado = self.r.leer(r::AR_RTC_STATUS);
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el chip no despierta: AR_RTC_STATUS={:#010x}", estado)));
        }
        self.r.quitar(r::AR_STA_ID1, r::AR_STA_ID1_PWR_SAV);
        self.energia = Energia::Despierto;
        Ok(())
    }

    /// Duerme hasta que se le despierte (`red` = falso) o despertando solo para
    /// las balizas.
    pub fn dormir(&mut self, red: bool) {
        let v = self.v;
        self.r.poner(r::AR_STA_ID1, r::AR_STA_ID1_PWR_SAV);
        if red {
            // AR9271 y AR9003 llevan el sueño solos; los demás esperan al aviso.
            if v.es_9271() || v.es_9003() {
                self.r.quitar(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN);
            } else {
                self.r.escribir(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_ON_INT);
            }
            self.energia = Energia::Red;
        } else {
            if v.es_9462() || v.es_9565() {
                self.r.quitar(r::AR_TIMER_MODE, 0xff);
                self.r.quitar(r::AR_NDP2_TIMER_MODE, 0xff);
                self.r.quitar(r::AR_SLP32_INC, 0xfffff);
                self.r.escribir(r::AR_MCI_INTERRUPT_RX_MSG_EN, 0);
                self.r.pausa_us(100);
            }
            self.r.quitar(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN);
            if !v.es_9003() {
                self.r.escribir(r::AR_RC, r::AR_RC_AHB | r::AR_RC_HOSTIF);
            }
            if !v.es_5416() && !v.es_9271() {
                self.r.quitar(r::AR_RTC_RESET, r::AR_RTC_RESET_EN);
                self.r.pausa_us(2);
            }
            self.dormido_del_todo = true;
            self.energia = Energia::Dormido;
        }
        if v.es_9003() {
            self.r.escribir(r::AR_WA, self.wa & !r::AR_WA_D3_L1_DISABLE);
        }
    }

    /// El enlace PCIe no se usa (AR5416 en PCI): se apaga su serializador.
    pub(crate) fn apagar_pcie(&mut self) {
        for v in [
            0x9248_fc00,
            0x2492_4924,
            0x2800_0029,
            0x5716_0824,
            0x2598_0579,
            0x0000_0000,
            0x1aaa_be40,
            0xbe10_5554,
            0x000e_1007,
        ] {
            self.r.escribir(r::AR_PCIE_SERDES, v);
        }
        self.r.escribir(r::AR_PCIE_SERDES2, 0);
    }

    /// Ajusta el serializador PCIe y el ahorro del enlace.
    pub fn configurar_pcie(&mut self) {
        let v = self.v;
        if !v.pcie || self.usb {
            return;
        }
        if v.es_9003() {
            let tabla = self.ini.pcie;
            for fila in tabla.recorrer() {
                self.r.escribir(fila.reg, fila.col(1));
            }
            self.r.poner(r::AR_PCIE_PM_CTRL, r::AR_PCIE_PM_CTRL_ENA);
            self.r.escribir(r::AR_WA, self.wa);
            return;
        }
        if v.es_9280() || !self.ini.pcie.vacia() {
            let tabla = self.ini.pcie;
            for fila in tabla.recorrer() {
                self.r.escribir(fila.reg, fila.col(1));
            }
        } else {
            for val in [
                0x9248_fc00,
                0x2492_4924,
                0x2800_0039,
                0x5316_0824,
                0xe598_0579,
                0x001d_efff,
                0x1aaa_be40,
                0xbe10_5554,
                0x000e_3007,
            ] {
                self.r.escribir(r::AR_PCIE_SERDES, val);
            }
            self.r.escribir(r::AR_PCIE_SERDES2, 0);
        }
        self.r.pausa_us(1000);
        let wa = if v.es_9285() || v.es_9271() || v.es_9287() {
            r::AR9285_WA_DEFAULT & !r::AR_WA_D3_L1_DISABLE | 1 << 6 | 1 << 7
        } else if v.es_9280() {
            r::AR9280_WA_DEFAULT
        } else {
            r::AR_WA_DEFAULT
        };
        self.r.escribir(r::AR_WA, wa);
        self.r.poner(r::AR_PCIE_PM_CTRL, r::AR_PCIE_PM_CTRL_ENA);
    }

    fn valor_pll(&mut self, canal: Option<CanalAth>) -> u32 {
        let v = self.v;
        let cinco = canal.is_some_and(|c| c.es_5g());
        if v.es_9003() {
            // REFDIV 5, DIV 0x2c.
            5 << 10 | 0x2c
        } else if v.desde_9280() {
            let (refdiv, div) = if cinco && !self.caps.reloj_rapido {
                if v.es_9280() { (10, 0x50) } else { (5, 0x28) }
            } else {
                (5, 0x2c)
            };
            crate::acceso::sm(refdiv, r::AR_RTC_9160_PLL_REFDIV) | crate::acceso::sm(div, r::AR_RTC_9160_PLL_DIV)
        } else if v.es_9160() {
            crate::acceso::sm(5, r::AR_RTC_9160_PLL_REFDIV)
                | crate::acceso::sm(if cinco { 0x50 } else { 0x58 }, r::AR_RTC_9160_PLL_DIV)
        } else {
            r::AR_RTC_PLL_REFDIV_5 | r::AR_RTC_PLL_DIV2 | crate::acceso::sm(if cinco { 0xa } else { 0xb }, r::AR_RTC_PLL_DIV)
        }
    }

    pub(crate) fn iniciar_pll(&mut self, canal: Option<CanalAth>) {
        let v = self.v;
        let mut pll = self.valor_pll(canal);
        if v.es_9485() || v.es_9565() {
            let b = &mut self.r;
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_BB_DPLL2_PLL_PWD, 1);
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_DPLL2_KD, 0x40);
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_DPLL2_KI, 0x4);
            b.fijar_campo(p3::AR_CH0_BB_DPLL1, p3::AR_CH0_BB_DPLL1_REFDIV, 0x5);
            b.fijar_campo(p3::AR_CH0_BB_DPLL1, p3::AR_CH0_BB_DPLL1_NINI, 0x58);
            b.fijar_campo(p3::AR_CH0_BB_DPLL1, p3::AR_CH0_BB_DPLL1_NFRAC, 0);
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_BB_DPLL2_OUTDIV, 1);
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_BB_DPLL2_LOCAL_PLL, 1);
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_BB_DPLL2_EN_NEGTRIG, 1);
            b.fijar_campo(p3::AR_CH0_BB_DPLL3, p3::AR_CH0_BB_DPLL3_PHASE_SHIFT, 0x6);
            b.fijar_campo(p3::AR_CH0_BB_DPLL2, p3::AR_CH0_BB_DPLL2_PLL_PWD, 0);
            b.pausa_us(1000);
        }
        if v.es_9565() {
            pll |= 0x40000;
        }
        self.r.escribir(r::AR_RTC_PLL_CONTROL, pll);
        if v.es_9485() || v.es_9462() || v.es_9565() {
            self.r.pausa_us(1000);
        }
        if v.es_9271() {
            // AR9271: el reloj del núcleo a 117 MHz.
            self.r.pausa_us(500);
            self.r.escribir(0x50040, 0x304);
        }
        self.r.pausa_us(100);
        self.r.escribir(r::AR_RTC_SLEEP_CLK, r::AR_RTC_FORCE_DERIVED_CLK);
    }

    /// Reinicia el MAC como pide el chip antes de poner un canal, despierta y
    /// arranca el PLL.
    fn reiniciar_chip(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        if self.v.es_9003() {
            self.r.escribir(r::AR_WA, self.wa);
            self.r.pausa_us(10);
        }
        self.r.escribir(r::AR_RTC_FORCE_WAKE, r::AR_RTC_FORCE_WAKE_EN | r::AR_RTC_FORCE_WAKE_ON_INT);
        if self.v.es_9280() {
            if self.eep.datos().lazo_abierto {
                self.reinicio_encendido()?;
            } else {
                self.reinicio_rtc(Reset::Frio)?;
            }
        } else {
            let rxe = if self.v.es_9003() { 0xc } else { 0x4 };
            let ocupado =
                self.dormido_del_todo || self.r.leer(r::AR_Q_TXE) != 0 || self.r.leer(r::AR_CR) & rxe != 0;
            self.reinicio_rtc(if ocupado { Reset::Frio } else { Reset::Templado })?;
        }
        self.energia = Energia::Desconocida;
        self.despertar()?;
        self.dormido_del_todo = false;
        self.iniciar_pll(Some(canal));
        Ok(())
    }

    /// Ciclos del reloj del MAC por microsegundo en el canal.
    pub fn reloj(&self) -> u32 {
        if self.v.fifo_asincrona() {
            return 117;
        }
        let Some(c) = self.canal else { return 22 };
        let base = if !c.es_5g() || self.caps.reloj_rapido { 44 } else { 40 };
        if c.es_40() { base * 2 } else { base }
    }

    pub(crate) fn reloj_rapido_en(&self, c: CanalAth) -> bool {
        c.es_5g() && self.caps.reloj_rapido
    }

    /// Ranura, SIFS y plazos de ACK/CTS del canal.
    pub fn ajustar_tiempos(&mut self) {
        let Some(c) = self.canal else { return };
        let reloj = self.reloj();
        let misc = self.misc;
        if misc != 0 {
            self.r.poner(r::AR_PCU_MISC, misc);
        }
        let sifs = if c.es_5g() { 16 } else { 10 };
        let (eifs, usec) = if self.v.fifo_asincrona() {
            (r::AR_D_GBL_IFS_EIFS_ASYNC_FIFO, r::AR_USEC_ASYNC_FIFO)
        } else {
            (self.r.leer(r::AR_D_GBL_IFS_EIFS) / reloj.max(1), self.r.leer(r::AR_USEC))
        };
        let mut ack = self.ranura + sifs;
        let mut cts = ack;
        if !c.es_5g() {
            ack += 64u32.saturating_sub(sifs + self.ranura);
            cts += 48u32.saturating_sub(sifs + self.ranura);
        }
        let reloj_de = |us: u32| us.saturating_mul(reloj).min(0xffff);
        self.r.escribir(r::AR_D_GBL_IFS_SIFS, reloj_de(sifs - 2));
        self.r.escribir(r::AR_D_GBL_IFS_SLOT, reloj_de(self.ranura));
        let tope_ack = crate::acceso::campo(u32::MAX, r::AR_TIME_OUT_ACK);
        let tope_cts = crate::acceso::campo(u32::MAX, r::AR_TIME_OUT_CTS);
        self.r.fijar_campo(r::AR_TIME_OUT, r::AR_TIME_OUT_ACK, reloj_de(ack).min(tope_ack));
        self.r.fijar_campo(r::AR_TIME_OUT, r::AR_TIME_OUT_CTS, reloj_de(cts).min(tope_cts));
        self.r.escribir(r::AR_D_GBL_IFS_EIFS, eifs.saturating_mul(reloj));
        let latencias = usec & (r::AR_USEC_TX_LAT | r::AR_USEC_RX_LAT);
        self.r.cambiar(
            r::AR_USEC,
            r::AR_USEC_TX_LAT | r::AR_USEC_RX_LAT | r::AR_USEC_USEC,
            (reloj - 1) & r::AR_USEC_USEC | latencias,
        );
    }

    fn ajustar_dma(&mut self) {
        let v = self.v;
        if !v.es_9003() {
            self.r.poner(r::AR_AHB_MODE, r::AR_AHB_PREFETCH_RD_EN);
        }
        // Ráfagas de 128 bytes en los dos sentidos.
        self.r.cambiar(r::AR_TXCFG, r::AR_TXCFG_DMASZ_MASK, r::AR_TXCFG_DMASZ_128B);
        if !v.es_9003() {
            let nivel = self.nivel_disparo_tx;
            self.r.fijar_campo(r::AR_TXCFG, r::AR_FTRIG, nivel);
        }
        self.r.cambiar(r::AR_RXCFG, r::AR_RXCFG_DMASZ_MASK, r::AR_RXCFG_DMASZ_128B);
        self.r.escribir(r::AR_RXFIFO_CFG, 0x200);
        if v.es_9003() {
            self.r.fijar_campo(r::AR_RXBP_THRESH, r::AR_RXBP_THRESH_HP, 1);
            self.r.fijar_campo(r::AR_RXBP_THRESH, r::AR_RXBP_THRESH_LP, 1);
        }
        if !v.es_9271() {
            let tam = if v.es_9285() { 0x380 } else { 0x700 };
            self.r.escribir(r::AR_PCU_TXBUF_CTRL, tam);
        }
    }

    pub fn fijar_modo(&mut self, modo: ModoMac) {
        self.modo = modo;
        let poner = match modo {
            ModoMac::PuntoAcceso => r::AR_STA_ID1_STA_AP | r::AR_STA_ID1_KSRCH_MODE,
            ModoMac::Estacion | ModoMac::Monitor => r::AR_STA_ID1_KSRCH_MODE,
        };
        if modo != ModoMac::Monitor {
            self.r.quitar(r::AR_CFG, r::AR_CFG_AP_ADHOC_INDICATION);
        }
        self.r.cambiar(r::AR_STA_ID1, r::AR_STA_ID1_STA_AP | r::AR_STA_ID1_ADHOC, poner);
    }

    /// La dirección propia y la máscara de las BSSID que se contestan.
    pub fn escribir_direccion(&mut self) {
        let m = self.mac;
        self.r.escribir(r::AR_STA_ID0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        let alto = u32::from(u16::from_le_bytes([m[4], m[5]]));
        self.r.cambiar(r::AR_STA_ID1, r::AR_STA_ID1_SADH_MASK, alto);
        let k = self.mascara_bssid;
        self.r.escribir(r::AR_BSSMSKL, u32::from_le_bytes([k[0], k[1], k[2], k[3]]));
        self.r.escribir(r::AR_BSSMSKU, u32::from(u16::from_le_bytes([k[4], k[5]])));
    }

    /// La BSSID y el número de asociación del enlace.
    pub fn escribir_bssid(&mut self) {
        let b = self.bssid;
        self.r.escribir(r::AR_BSS_ID0, u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let alto = u32::from(u16::from_le_bytes([b[4], b[5]]));
        self.r.escribir(r::AR_BSS_ID1, alto | u32::from(self.aid & 0x3fff) << r::AR_BSS_ID1_AID_S);
    }

    fn iniciar_qos(&mut self) {
        self.r.agrupar();
        self.r.escribir(r::AR_MIC_QOS_CONTROL, 0x100aa);
        self.r.escribir(r::AR_MIC_QOS_SELECT, 0x3210);
        self.r.escribir(
            r::AR_QOS_NO_ACK,
            crate::acceso::sm(2, r::AR_QOS_NO_ACK_TWO_BIT) | crate::acceso::sm(5, r::AR_QOS_NO_ACK_BIT_OFF),
        );
        self.r.escribir(r::AR_TXOP_X, r::AR_TXOP_X_VAL);
        for reg in [r::AR_TXOP_0_3, r::AR_TXOP_4_7, r::AR_TXOP_8_11, r::AR_TXOP_12_15] {
            self.r.escribir(reg, u32::MAX);
        }
        self.r.soltar();
    }

    /// Las tramas de gestión protegidas van cifradas por el equipo o por el
    /// chip según la revisión.
    fn iniciar_gestion_protegida(&mut self) {
        let v = self.v;
        if v.desde_9280() {
            self.r.fijar_campo(r::AR_AES_MUTE_MASK1, r::AR_AES_MUTE_MASK1_FC_MGMT, 0xc7ff);
        } else if v.es_9160() {
            self.r.quitar(r::AR_PCU_MISC_MODE2, r::AR_PCU_MISC_MODE2_MGMT_CRYPTO_ENABLE);
            self.r.poner(r::AR_PCU_MISC_MODE2, r::AR_PCU_MISC_MODE2_NO_CRYPTO_FOR_NON_DATA_PKT);
        }
    }

    /// Reinicia el chip entero y lo deja en `canal`, con las colas, los
    /// filtros y la calibración en marcha. Las claves de la caché se conservan.
    pub fn reiniciar(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let v = self.v;
        if canal.es_5g() && !self.caps.g5 || !canal.es_5g() && !self.caps.g2 {
            return Err(Fallo::no_soportado(&format!("{} MHz en esta tarjeta", canal.mhz)));
        }
        self.despertar()?;
        if self.canal.is_some() && !self.dormido_del_todo {
            self.leer_ruido();
        }
        let antena = match self.r.leer(r::AR_DEF_ANTENNA) {
            0 => 1,
            a => a,
        };
        let sta_id1 = self.r.leer(r::AR_STA_ID1) & r::AR_STA_ID1_BASE_RATE_11B;
        let tsf = self.tsf();
        let inicio = Instante::ahora();
        let led = self.r.leer(r::AR_CFG_LED)
            & (r::AR_CFG_LED_ASSOC_CTL | r::AR_CFG_LED_MODE_SEL | r::AR_CFG_LED_BLINK_THRESH_SEL | r::AR_CFG_LED_BLINK_SLOW);
        self.apagar_banda_base();
        let primero_9271 = v.es_9271() && self.canal.is_none();
        if primero_9271 {
            self.r.escribir(r::AR9271_RESET_POWER_DOWN_CONTROL, r::AR9271_RADIO_RF_RST);
            self.r.pausa_us(50);
        }
        self.reiniciar_chip(canal)?;
        if primero_9271 {
            self.r.escribir(r::AR9271_RESET_POWER_DOWN_CONTROL, r::AR9271_GATE_MAC_CTL);
            self.r.pausa_us(50);
        }
        let pasado = inicio.transcurrido().como_us();
        self.fijar_tsf(tsf.saturating_add(pasado));
        if v.desde_9280() {
            let reg = if v.es_9003() { r::AR_GPIO_INPUT_EN_VAL_9300 } else { r::AR_GPIO_INPUT_EN_VAL };
            self.r.poner(reg, r::AR_GPIO_JTAG_DISABLE);
        }
        if v.fifo_asincrona() {
            self.r.poner(r::AR_MAC_PCU_ASYNC_FIFO_REG3, r::AR_MAC_PCU_ASYNC_FIFO_REG3_DATAPATH_SEL);
            self.r.poner(p2::AR_PHY_MODE, p2::AR_PHY_MODE_ASYNCFIFO);
            self.r.quitar(r::AR_MAC_PCU_ASYNC_FIFO_REG3, r::AR_MAC_PCU_ASYNC_FIFO_REG3_SOFT_RESET);
            self.r.poner(r::AR_MAC_PCU_ASYNC_FIFO_REG3, r::AR_MAC_PCU_ASYNC_FIFO_REG3_SOFT_RESET);
        }
        self.canal = Some(canal);
        self.poner_tablas(canal)?;
        self.fijar_modo_rf(canal);
        self.iniciar_gestion_protegida();
        self.fijar_pendiente_delta(canal);
        self.ajustar_placa(canal);
        // Lo que identifica al equipo y a su enlace.
        let defecto = self.sta_id1;
        self.r.cambiar(
            r::AR_STA_ID1,
            !r::AR_STA_ID1_SADH_MASK,
            sta_id1 | r::AR_STA_ID1_RTS_USE_DEF | defecto,
        );
        self.escribir_direccion();
        self.r.escribir(r::AR_DEF_ANTENNA, antena);
        self.escribir_bssid();
        self.r.escribir(r::AR_ISR, u32::MAX);
        self.r.escribir(r::AR_RSSI_THR, r::INIT_RSSI_THR);
        self.fijar_modo(self.modo);
        self.sintonizar(canal)?;
        self.mitigar_espurias(canal);
        self.iniciar_colas();
        self.iniciar_interrupciones();
        self.ani_leer_base();
        self.iniciar_qos();
        self.ajustar_tiempos();
        if v.fifo_asincrona() {
            self.r.poner(r::AR_MAC_PCU_LOGIC_ANALYZER, r::AR_MAC_PCU_LOGIC_ANALYZER_DISBUG20768);
            self.r.fijar_campo(r::AR_AHB_MODE, r::AR_AHB_CUSTOM_BURST_EN, r::AR_AHB_CUSTOM_BURST_ASYNC_FIFO_VAL);
            self.r.poner(r::AR_PCU_MISC_MODE2, r::AR_PCU_MISC_MODE2_ENABLE_AGGWEP);
        }
        self.r.poner(r::AR_STA_ID1, r::AR_STA_ID1_PRESERVE_SEQNUM);
        self.ajustar_dma();
        if !v.es_9462() && !v.es_9565() {
            let obs = if v.es_9003() { r::AR_OBS_9300 } else { r::AR_OBS };
            self.r.escribir(obs, 8);
        }
        // Junta las interrupciones de recepción.
        let (ultima, primera) = if v.es_9003() { (500, 2000) } else { (250, 700) };
        self.r.fijar_campo(r::AR_RIMT, r::AR_RIMT_LAST, ultima);
        self.r.fijar_campo(r::AR_RIMT, r::AR_RIMT_FIRST, primera);
        self.encender_banda_base(canal);
        self.calibrar_al_reiniciar(canal)?;
        self.restaurar_cadenas();
        self.r.escribir(r::AR_CFG_LED, led | r::AR_CFG_SCLK_32KHZ);
        // En USB el chip entrega los descriptores con los bytes como los quiere
        // el firmware.
        if self.usb {
            let orden = if v.es_9271() { r::AR_CFG_SWRB | r::AR_CFG_SWTB } else { r::AR_CFG_SWTD | r::AR_CFG_SWRD };
            self.r.escribir(r::AR_CFG, orden);
        }
        if v.es_9003() {
            if let Err(f) = self.cargar_ruido(canal) {
                self.anotar(f.texto);
            }
            self.iniciar_ruido(true);
            self.vigilar_banda_base();
        }
        self.r.comprobar()
    }

    /// Pone otro canal. Por ahora con el reinicio entero.
    pub fn cambiar_canal(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.reiniciar(canal)
    }

    /// `false` si el MAC o la banda base se han quedado colgados.
    pub fn vivo(&mut self) -> bool {
        let cfg = self.r.leer(r::AR_CFG);
        if cfg == 0xdead_beef || cfg == u32::MAX {
            return false;
        }
        if self.v.es_9003() {
            return !self.mac_colgado();
        }
        if self.v.mac >= super::version::V9285 {
            return true;
        }
        let anterior = self.r.leer(r::AR_OBS_BUS_1);
        for _ in 0..16 {
            self.r.pausa_us(5);
            let ahora = self.r.leer(r::AR_OBS_BUS_1);
            let atascado = ahora & 0x7e7f_ffef == 0x0070_2400
                || matches!(ahora & 0x7e00_0b00, 0x1e00_0000 | 0x5200_0b00 | 0x1800_0b00);
            if ahora != anterior && !atascado {
                return true;
            }
        }
        false
    }

    /// El estado de las cadenas DCU parado en 6 con el PCU esperando.
    fn mac_colgado(&mut self) -> bool {
        for _ in 0..50 {
            let cadenas = self.r.leer(r::AR_DMADBG_4) | self.r.leer(r::AR_DMADBG_5);
            let pcu = self.r.leer(r::AR_DMADBG_6) & 3;
            let colgada = (0..5).any(|i| {
                let e = cadenas >> (5 * i) & 0x1f;
                e == 0x6
            });
            if !colgada || pcu != 1 {
                return false;
            }
        }
        true
    }

    /// Un NAV enorme deja la tarjeta callada: se borra.
    pub fn revisar_nav(&mut self) {
        let nav = self.r.leer(r::AR_NAV);
        if nav != 0xdead_beef && nav > 0x7fff {
            self.r.escribir(r::AR_NAV, 0);
            self.anotar(format!("NAV de {:#x} borrado", nav));
        }
    }

    /// Deja el chip reiniciado y parado.
    pub fn parar(&mut self) -> Result<(), Fallo> {
        self.despertar()?;
        self.reinicio_rtc(Reset::Frio)?;
        self.iniciar_pll(None);
        self.canal = None;
        self.r.comprobar()
    }

    /// Para y apaga todo lo que se pueda (antes de suspender o soltar).
    pub fn apagar(&mut self) {
        let _ = self.parar();
        self.configurar_pcie();
        self.dormir(false);
    }
}
