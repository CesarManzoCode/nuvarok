//! La banda base y la radio de AR9003 (AR9380, AR9580, AR9485, AR9462 y
//! QCA9565).

use super::Ath9;
use super::regs::{p3, r};
use crate::canal::CanalAth;

impl Ath9 {
    /// El sintetizador fraccionario del bloque de 65 nm, con el doblador puesto.
    pub(crate) fn sintonizar_9003(&mut self, canal: CanalAth) {
        let f = u32::from(canal.centro());
        let (sel, modo_b) = if f < 4800 {
            let sel = if self.v.es_9485() || self.v.es_9565() {
                // f*4/120 en 7 bits enteros y 17 de fracción.
                (f * 4 / 120) << 17 | (f * 4 % 120) * 0x20000 / 120
            } else {
                f * 0x10000 / 15
            };
            (sel, 1u32)
        } else {
            (f * 0x8000 / 15 >> 1, 0)
        };
        self.r.escribir(p3::AR_PHY_SYNTH_CONTROL, modo_b << 29);
        // AR9462 y AR9565 tienen este bit una posición más abajo.
        let largo = if self.v.es_9462() || self.v.es_9565() { 0x1 } else { 0x2 };
        self.r.fijar_campo(p3::AR_PHY_65NM_CH0_SYNTH4, largo, 1);
        // Se escribe dos veces: la segunda con la orden de cargar.
        let valor = sel << 2 | 1 << 30;
        self.r.escribir(p3::AR_PHY_65NM_CH0_SYNTH7, valor);
        self.r.escribir(p3::AR_PHY_65NM_CH0_SYNTH7, valor | 1 << 31);
    }

    /// Vuelve a enganchar el doblador del sintetizador tras las tablas.
    pub(crate) fn arreglar_doblador(&mut self) {
        if !(self.v.es_9380() || self.v.es_9580()) {
            return;
        }
        const RXTX2: [u32; 3] =
            [p3::AR_PHY_65NM_CH0_RXTX2, p3::AR_PHY_65NM_CH1_RXTX2, p3::AR_PHY_65NM_CH2_RXTX2];
        let ambos = 1 << p3::AR_PHY_65NM_CH0_RXTX2_SYNTHON_MASK_S | 1 << p3::AR_PHY_65NM_CH0_RXTX2_SYNTHOVR_MASK_S;
        for reg in RXTX2 {
            self.r.cambiar(reg, ambos, 0);
        }
        self.r.pausa_us(200);
        for reg in RXTX2 {
            self.r.quitar(reg, p3::AR_PHY_65NM_CH0_RXTX2_SYNTHON_MASK);
        }
        self.r.pausa_us(1);
        for reg in RXTX2 {
            self.r.fijar_campo(reg, p3::AR_PHY_65NM_CH0_RXTX2_SYNTHON_MASK, 1);
        }
        self.r.pausa_us(200);
        self.r.fijar_campo(p3::AR_PHY_65NM_CH0_SYNTH12, p3::AR_PHY_65NM_CH0_SYNTH12_VREFMUL3, 0xf);
        for reg in RXTX2 {
            self.r.cambiar(reg, 0, ambos);
        }
    }

    pub(crate) fn pisar_tablas_9003(&mut self) {
        // La recepción queda parada hasta que el reinicio termine.
        self.r.poner(r::AR_DIAG_SW, r::AR_DIAG_RX_DIS | r::AR_DIAG_RX_ABORT);
        let m = self.r.leer(r::AR_PCU_MISC_MODE2) & !r::AR_ADHOC_MCAST_KEYID_ENABLE;
        self.r.escribir(
            r::AR_PCU_MISC_MODE2,
            m | r::AR_AGG_WEP_ENABLE_FIX | r::AR_AGG_WEP_ENABLE | r::AR_PCU_MISC_MODE2_CFP_IGNORE,
        );
        self.r.escribir(r::AR_GLB_SWREG_DISCONT_MODE, r::AR_GLB_SWREG_DISCONT_EN_BT_WLAN);
        // Reloj lento de 40 MHz del cristal.
        self.r.escribir(r::AR_RTC_DERIVED_CLK, 0x261 << 1);
        self.r.escribir(r::AR_SLP32_MODE, 0x0010_f400);
        self.r.escribir(r::AR_SLP32_INC, 0x0001_e800);
        self.r.pausa_us(100);
    }

    /// El canal 14 va sin el umbral de potencia del calibrado en frecuencia.
    pub(crate) fn quitar_umbral_fcal(&mut self) {
        self.r.fijar_campo(p3::AR_PHY_FCAL_2_0, p3::AR_PHY_FLC_PWR_THRESH, 0);
    }

    /// El vigilante de la banda base: avisa (sin reiniciar nada) si lleva 25 ms
    /// colgada.
    pub(crate) fn vigilar_banda_base(&mut self) {
        let previo = self.r.leer(p3::AR_PHY_WATCHDOG_CTL_2) & p3::AR_PHY_WATCHDOG_CNTL2_MASK;
        self.r.escribir(
            p3::AR_PHY_WATCHDOG_CTL_2,
            (previo | p3::AR_PHY_WATCHDOG_IRQ_ENABLE) & !p3::AR_PHY_WATCHDOG_RST_ENABLE,
        );
        // La unidad es 2^15 ciclos de 44 u 88 MHz: 0,74 o 0,37 ms.
        let unidad = if self.canal.is_some_and(|c| c.es_40()) { 37 } else { 74 };
        let cuenta: u32 = 25 * 100 / unidad;
        self.r.escribir(
            p3::AR_PHY_WATCHDOG_CTL_1,
            p3::AR_PHY_WATCHDOG_NON_IDLE_ENABLE
                | p3::AR_PHY_WATCHDOG_IDLE_MASK
                | p3::AR_PHY_WATCHDOG_NON_IDLE_MASK & cuenta << 2,
        );
    }
}
