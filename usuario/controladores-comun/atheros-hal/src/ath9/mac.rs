//! El MAC: colas de envío, arranque y parada del DMA, filtro de recepción,
//! interrupciones, balizas y el reloj de la red.

use controlador::Fallo;
use controlador::espera;

use super::regs::r;
use super::{Ath9, ModoMac};
use crate::acceso::sm;

/// Colas de datos: una por categoría de acceso, de fondo (0) a voz (3).
pub const COLAS_DATOS: u32 = 4;
/// Las de grupo que salen tras el DTIM y la de la baliza.
pub const COLA_CAB: u32 = 8;
pub const COLA_BALIZA: u32 = 9;
const COLAS: usize = 10;
const TU_US: u32 = 1024;
/// Margen con que el chip pide la baliza antes de su hora, en TU.
const ADELANTO_DMA: u32 = 1;
const ADELANTO_AVISO: u32 = 6;

/// Los parámetros EDCA de una cola.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParametrosCola {
    pub aifs: u8,
    /// Ventanas ya elevadas (2^n - 1).
    pub cwmin: u16,
    pub cwmax: u16,
    /// Cuánto puede retener el canal; 0 una trama cada vez.
    pub txop_us: u32,
}

impl ParametrosCola {
    pub const POR_OMISION: ParametrosCola = ParametrosCola { aifs: 2, cwmin: 15, cwmax: 1023, txop_us: 0 };
}

#[derive(Clone, Copy)]
pub(crate) struct Colas {
    pub(crate) parametros: [ParametrosCola; COLAS],
    /// Intervalo de baliza en TU si se es punto de acceso; 0 si no.
    pub(crate) baliza_tu: u32,
}

impl Default for Colas {
    fn default() -> Colas {
        let mut parametros = [ParametrosCola::POR_OMISION; COLAS];
        // La baliza y lo de grupo salen en cuanto el canal queda libre.
        parametros[COLA_BALIZA as usize] = ParametrosCola { aifs: 1, cwmin: 0, cwmax: 0, txop_us: 0 };
        Colas { parametros, baliza_tu: 0 }
    }
}

/// Lo que pide atención, ya confirmado en el chip.
#[derive(Clone, Copy, Debug, Default)]
pub struct Interrupciones {
    /// `AR_ISR`.
    pub isr: u32,
    /// `AR_ISR_S2` (balizas, tiempo del transmisor).
    pub isr2: u32,
    /// Causas del lado del bus.
    pub bus: u32,
}

impl Interrupciones {
    pub fn hay_algo(&self) -> bool {
        self.isr != 0 || self.bus != 0
    }
    pub fn recibio(&self) -> bool {
        self.isr
            & (r::AR_ISR_RXOK
                | r::AR_ISR_RXDESC
                | r::AR_ISR_RXERR
                | r::AR_ISR_RXEOL
                | r::AR_ISR_RXORN
                | r::AR_ISR_RXMINTR
                | r::AR_ISR_RXINTM)
            != 0
    }
    pub fn envio(&self) -> bool {
        self.isr
            & (r::AR_ISR_TXOK
                | r::AR_ISR_TXDESC
                | r::AR_ISR_TXERR
                | r::AR_ISR_TXEOL
                | r::AR_ISR_TXMINTR
                | r::AR_ISR_TXINTM)
            != 0
    }
    /// La FIFO de envío se quedó sin datos a media trama.
    pub fn envio_sin_datos(&self) -> bool {
        self.isr & r::AR_ISR_TXURN != 0
    }
    /// Sin descriptores de recepción.
    pub fn recepcion_llena(&self) -> bool {
        self.isr & (r::AR_ISR_RXEOL | r::AR_ISR_RXORN) != 0
    }
    /// Toca preparar la baliza.
    pub fn hora_de_baliza(&self) -> bool {
        self.isr & r::AR_ISR_SWBA != 0
    }
    /// El envío lleva demasiado sin avanzar.
    pub fn envio_atascado(&self) -> bool {
        self.isr2 & r::AR_ISR_S2_GTT != 0
    }
    /// El bus contestó con un error: hay que reiniciar.
    pub fn fatal(&self) -> bool {
        self.bus & (r::AR_INTR_SYNC_HOST1_FATAL | r::AR_INTR_SYNC_HOST1_PERR | r::AR_INTR_SYNC_RADM_CPL_TIMEOUT) != 0
    }
}

impl Ath9 {
    pub fn tsf(&mut self) -> u64 {
        let mut alto = self.r.leer(r::AR_TSF_U32);
        let mut bajo = 0;
        for _ in 0..10 {
            bajo = self.r.leer(r::AR_TSF_L32);
            let otra = self.r.leer(r::AR_TSF_U32);
            if otra == alto {
                break;
            }
            alto = otra;
        }
        u64::from(alto) << 32 | u64::from(bajo)
    }

    pub fn fijar_tsf(&mut self, valor: u64) {
        self.r.escribir(r::AR_TSF_L32, valor as u32);
        self.r.escribir(r::AR_TSF_U32, (valor >> 32) as u32);
    }

    pub(crate) fn iniciar_colas(&mut self) {
        self.r.agrupar();
        for i in 0..COLAS as u32 {
            self.r.escribir(r::AR_DQCUMASK + 4 * i, 1 << i);
        }
        self.r.soltar();
        for cola in 0..COLAS_DATOS {
            self.preparar_cola(cola);
        }
        self.preparar_cola(COLA_CAB);
        self.preparar_cola(COLA_BALIZA);
    }

    /// Cambia los parámetros de una cola; valen ya y se conservan al reiniciar.
    pub fn fijar_cola(&mut self, cola: u32, p: ParametrosCola) {
        let Some(donde) = self.colas.parametros.get_mut(cola as usize) else { return };
        *donde = p;
        if self.canal.is_some() {
            self.preparar_cola(cola);
        }
    }

    fn preparar_cola(&mut self, q: u32) {
        let Some(p) = self.colas.parametros.get(q as usize).copied() else { return };
        // Las ventanas tienen la forma 2^n - 1.
        let ventana = |v: u16| {
            if v == 0 {
                return 0;
            }
            let mut c = 1u32;
            while c < u32::from(v).min(1023) {
                c = c << 1 | 1;
            }
            c
        };
        let salto = 4 * q;
        self.r.agrupar();
        self.r.escribir(
            r::AR_DLCL_IFS + salto,
            sm(ventana(p.cwmin), r::AR_D_LCL_IFS_CWMIN)
                | sm(ventana(p.cwmax), r::AR_D_LCL_IFS_CWMAX)
                | sm(p.aifs.into(), r::AR_D_LCL_IFS_AIFS),
        );
        self.r.escribir(
            r::AR_DRETRY_LIMIT + salto,
            sm(32, r::AR_D_RETRY_LIMIT_STA_SH) | sm(32, r::AR_D_RETRY_LIMIT_STA_LG) | sm(10, r::AR_D_RETRY_LIMIT_FR_SH),
        );
        let mut qmisc = r::AR_Q_MISC_DCU_EARLY_TERM_REQ;
        let mut dmisc = r::AR_D_MISC_CW_BKOFF_EN | r::AR_D_MISC_FRAG_WAIT_EN | 0x2;
        let bloqueo_global = sm(r::AR_D_MISC_ARB_LOCKOUT_CNTRL_GLOBAL, r::AR_D_MISC_ARB_LOCKOUT_CNTRL);
        match q {
            COLA_BALIZA => {
                qmisc |= r::AR_Q_MISC_FSP_DBA_GATED | r::AR_Q_MISC_BEACON_USE | r::AR_Q_MISC_CBR_INCR_DIS1;
                dmisc |= bloqueo_global | r::AR_D_MISC_BEACON_USE | r::AR_D_MISC_POST_FR_BKOFF_DIS;
            }
            COLA_CAB => {
                qmisc |= r::AR_Q_MISC_FSP_DBA_GATED | r::AR_Q_MISC_CBR_INCR_DIS1 | r::AR_Q_MISC_CBR_INCR_DIS0;
                dmisc |= bloqueo_global;
                // Lo de grupo tiene el 80 % del intervalo de baliza.
                let tu = (self.colas.baliza_tu.max(100) * 80 / 100).saturating_sub(ADELANTO_AVISO - ADELANTO_DMA);
                self.r.escribir(r::AR_QRDYTIMECFG + salto, tu.saturating_mul(TU_US) | r::AR_Q_RDYTIMECFG_EN);
            }
            _ => {}
        }
        self.r.escribir(r::AR_QMISC + salto, qmisc);
        self.r.escribir(r::AR_DMISC + salto, dmisc);
        let rafaga = p.txop_us.min(0x000f_ffff);
        self.r.escribir(
            r::AR_DCHNTIME + salto,
            sm(rafaga, r::AR_D_CHNTIME_DUR) | if rafaga != 0 { r::AR_D_CHNTIME_EN } else { 0 },
        );
        if self.v.es_9003() {
            self.r.escribir(r::AR_Q_DESC_CRCCHK, r::AR_Q_DESC_CRCCHK_EN);
        }
        self.r.soltar();
    }

    pub(crate) fn iniciar_interrupciones(&mut self) {
        let mut imr = r::AR_IMR_TXERR
            | r::AR_IMR_TXURN
            | r::AR_IMR_RXERR
            | r::AR_IMR_RXORN
            | r::AR_IMR_BCNMISC
            | r::AR_IMR_RXINTM
            | r::AR_IMR_RXMINTR
            | r::AR_IMR_TXOK;
        if self.v.es_9003() {
            imr |= r::AR_IMR_RXOK_HP;
        } else {
            imr |= r::AR_IMR_TXDESC | r::AR_IMR_TXEOL | r::AR_IMR_RXEOL;
        }
        if self.colas.baliza_tu != 0 {
            imr |= r::AR_IMR_SWBA;
        }
        self.imr = imr;
        let colas = (1 << COLAS_DATOS) - 1 | 1 << COLA_CAB | 1 << COLA_BALIZA;
        self.r.agrupar();
        self.r.escribir(r::AR_IMR_S0, sm(colas, r::AR_IMR_S0_QCU_TXOK) | sm(colas, r::AR_IMR_S0_QCU_TXDESC));
        self.r.escribir(r::AR_IMR_S1, sm(colas, r::AR_IMR_S1_QCU_TXERR) | sm(colas, r::AR_IMR_S1_QCU_TXEOL));
        self.r.escribir(r::AR_IMR_S2, sm(colas, r::AR_IMR_S2_QCU_TXURN) | r::AR_IMR_S2_GTT);
        self.r.escribir(r::AR_IMR, imr);
        self.r.escribir(r::AR_INTR_SYNC_CAUSE, u32::MAX);
        self.r.escribir(r::AR_INTR_SYNC_ENABLE, r::AR_INTR_SYNC_DEFAULT);
        self.r.escribir(r::AR_INTR_SYNC_MASK, 0);
        if self.v.es_9003() {
            for reg in [
                r::AR_INTR_PRIO_ASYNC_ENABLE,
                r::AR_INTR_PRIO_ASYNC_MASK,
                r::AR_INTR_PRIO_SYNC_ENABLE,
                r::AR_INTR_PRIO_SYNC_MASK,
            ] {
                self.r.escribir(reg, 0);
            }
        }
        self.r.soltar();
    }

    pub fn activar_interrupciones(&mut self) {
        self.r.escribir(r::AR_IER, r::AR_IER_ENABLE);
        if !self.usb {
            self.r.escribir(r::AR_INTR_ASYNC_ENABLE, r::AR_INTR_MAC_IRQ);
            self.r.escribir(r::AR_INTR_ASYNC_MASK, r::AR_INTR_MAC_IRQ);
            self.r.escribir(r::AR_INTR_SYNC_ENABLE, r::AR_INTR_SYNC_DEFAULT);
            self.r.escribir(r::AR_INTR_SYNC_MASK, r::AR_INTR_SYNC_DEFAULT);
        }
    }

    pub fn desactivar_interrupciones(&mut self) {
        self.r.escribir(r::AR_IER, r::AR_IER_DISABLE);
        self.r.leer(r::AR_IER);
        if !self.usb {
            self.r.escribir(r::AR_INTR_ASYNC_ENABLE, 0);
            self.r.leer(r::AR_INTR_ASYNC_ENABLE);
            self.r.escribir(r::AR_INTR_SYNC_ENABLE, 0);
            self.r.leer(r::AR_INTR_SYNC_ENABLE);
        }
    }

    /// Lee y confirma las causas (PCI). Vacío si la interrupción no era suya.
    pub fn leer_interrupciones(&mut self) -> Interrupciones {
        let mut i = Interrupciones::default();
        let asincrona = self.r.leer(r::AR_INTR_ASYNC_CAUSE);
        if asincrona == u32::MAX {
            return i;
        }
        if asincrona & r::AR_INTR_MAC_IRQ != 0
            && self.r.leer(r::AR_RTC_STATUS) & r::AR_RTC_STATUS_M == r::AR_RTC_STATUS_ON
        {
            i.isr = self.r.leer(r::AR_ISR);
        }
        i.bus = self.r.leer(r::AR_INTR_SYNC_CAUSE) & r::AR_INTR_SYNC_DEFAULT;
        if i.isr == u32::MAX {
            i.isr = 0;
        }
        if i.isr != 0 {
            if i.isr & r::AR_ISR_BCNMISC != 0 {
                i.isr2 = self.r.leer(r::AR_ISR_S2);
                self.r.escribir(r::AR_ISR_S2, i.isr2);
            }
            // Las causas por cola se borran antes que su resumen.
            for reg in [r::AR_ISR_S0, r::AR_ISR_S1] {
                let v = self.r.leer(reg);
                self.r.escribir(reg, v);
            }
            self.r.escribir(r::AR_ISR, i.isr);
            self.r.leer(r::AR_ISR);
        }
        if i.bus != 0 {
            if i.bus & r::AR_INTR_SYNC_RADM_CPL_TIMEOUT != 0 {
                self.r.escribir(r::AR_RC, r::AR_RC_HOSTIF);
                self.r.escribir(r::AR_RC, 0);
            }
            self.r.escribir(r::AR_INTR_SYNC_CAUSE, i.bus);
            self.r.leer(r::AR_INTR_SYNC_CAUSE);
        }
        i
    }

    // --- Envío ---

    /// Pone el descriptor con que empieza la cola.
    pub fn poner_inicio_de_cola(&mut self, q: u32, direccion: u32) {
        self.r.escribir(r::AR_QTXDP + 4 * q, direccion);
    }

    pub fn arrancar_cola(&mut self, q: u32) {
        self.r.escribir(r::AR_Q_TXE, 1 << q);
    }

    /// Tramas que la cola tiene sin mandar.
    pub fn pendientes(&mut self, q: u32) -> u32 {
        let n = self.r.leer(r::AR_QSTS + 4 * q) & r::AR_Q_STS_PEND_FR_CNT;
        if n == 0 && self.r.leer(r::AR_Q_TXE) & (1 << q) != 0 { 1 } else { n }
    }

    pub fn parar_cola(&mut self, q: u32) -> bool {
        self.r.escribir(r::AR_Q_TXD, 1 << q);
        let parada = espera::hasta(1_000, || self.pendientes(q) == 0);
        self.r.escribir(r::AR_Q_TXD, 0);
        parada
    }

    /// Para el envío de todas las colas, cortando la espera de canal libre.
    pub fn abortar_envio(&mut self) -> bool {
        self.r.escribir(r::AR_Q_TXD, r::AR_Q_TXD_M);
        self.r.poner(r::AR_PCU_MISC, r::AR_PCU_FORCE_QUIET_COLL | r::AR_PCU_CLEAR_VMF);
        self.r.poner(r::AR_DIAG_SW, r::AR_DIAG_FORCE_CH_IDLE_HIGH);
        self.r.poner(r::AR_D_GBL_IFS_MISC, r::AR_D_GBL_IFS_MISC_IGNORE_BACKOFF);
        let mut todas = true;
        for q in 0..COLAS as u32 {
            todas &= espera::hasta(5_000, || self.pendientes(q) == 0);
        }
        self.r.quitar(r::AR_PCU_MISC, r::AR_PCU_FORCE_QUIET_COLL | r::AR_PCU_CLEAR_VMF);
        self.r.quitar(r::AR_DIAG_SW, r::AR_DIAG_FORCE_CH_IDLE_HIGH);
        self.r.quitar(r::AR_D_GBL_IFS_MISC, r::AR_D_GBL_IFS_MISC_IGNORE_BACKOFF);
        self.r.escribir(r::AR_Q_TXD, 0);
        todas
    }

    /// Sube el umbral de la FIFO de envío tras quedarse sin datos.
    pub fn subir_disparo_tx(&mut self) {
        if self.v.es_9003() {
            return;
        }
        let tope = if self.v.es_9285() || self.v.es_9271() { 0x1f } else { 0x3f };
        let nivel = self.r.campo(r::AR_TXCFG, r::AR_FTRIG);
        if nivel < tope {
            self.nivel_disparo_tx = nivel + 1;
            self.r.fijar_campo(r::AR_TXCFG, r::AR_FTRIG, nivel + 1);
        }
    }

    /// Calla o deja enviar a la estación de la entrada `entrada` de la caché de
    /// claves (punto de acceso con estaciones dormidas).
    pub fn detener_estacion(&mut self, entrada: u8, detenida: bool) {
        for dcu in 0..10 {
            let valor = sm(u32::from(detenida), r::AR_D_TXBLK_WRITE_COMMAND)
                | sm(dcu, r::AR_D_TXBLK_WRITE_DCU)
                | sm(u32::from(entrada / 16), r::AR_D_TXBLK_WRITE_SLICE)
                | 1 << (entrada % 16);
            self.r.escribir(r::AR_D_TXBLK_BASE, valor);
        }
    }

    /// AR9003: el anillo donde el chip deja cómo terminó cada envío.
    pub fn anillo_de_estado(&mut self, inicio: u32, fin: u32) {
        self.r.escribir(r::AR_Q_STATUS_RING_START, inicio);
        self.r.escribir(r::AR_Q_STATUS_RING_END, fin);
    }

    // --- Recepción ---

    /// AR5008 a AR9287: el primer descriptor de la lista de recepción.
    pub fn poner_inicio_de_recepcion(&mut self, direccion: u32) {
        self.r.escribir(r::AR_RXDP, direccion);
    }

    /// AR9003: entrega un buffer a la cola de prioridad alta o baja.
    pub fn entregar_buffer(&mut self, alta: bool, direccion: u32) {
        self.r.escribir(if alta { r::AR_HP_RXDP } else { r::AR_LP_RXDP }, direccion);
    }

    pub fn fijar_tam_buffer(&mut self, tam: u32) {
        self.r.escribir(r::AR_DATABUF_SIZE, tam & r::AR_DATABUF_SIZE_MASK);
    }

    pub fn arrancar_recepcion(&mut self) {
        // AR9003 (EDMA) recibe con los buffers ya entregados: `AR_CR` va a 0.
        let valor = if self.v.es_9003() { 0 } else { r::AR_CR_RXE };
        self.r.escribir(r::AR_CR, valor);
        self.r.quitar(r::AR_DIAG_SW, r::AR_DIAG_RX_DIS | r::AR_DIAG_RX_ABORT);
    }

    pub fn parar_recepcion(&mut self) -> Result<(), Fallo> {
        self.r.poner(r::AR_DIAG_SW, r::AR_DIAG_RX_DIS | r::AR_DIAG_RX_ABORT);
        self.fijar_filtro(0);
        self.r.escribir(r::AR_CR, r::AR_CR_RXD);
        let rxe = if self.v.es_9003() { 0xc } else { r::AR_CR_RXE };
        self.r.esperar("parada de la recepción", r::AR_CR, rxe, 0, 10_000)
    }

    /// Qué tramas entrega el chip: los bits `FILTRO_*`.
    pub fn fijar_filtro(&mut self, bits: u32) {
        self.r.agrupar();
        self.r.escribir(r::AR_RX_FILTER, bits);
        let mut fisicos = 0;
        if bits & FILTRO_RADAR != 0 {
            fisicos |= r::AR_PHY_ERR_RADAR;
        }
        if bits & FILTRO_ERRORES_FISICOS != 0 {
            fisicos |= r::AR_PHY_ERR_OFDM_TIMING | r::AR_PHY_ERR_CCK_TIMING;
        }
        self.r.escribir(r::AR_PHY_ERR, fisicos);
        self.r.soltar();
        if fisicos != 0 {
            self.r.poner(r::AR_RXCFG, r::AR_RXCFG_ZLFDMA);
        } else {
            self.r.quitar(r::AR_RXCFG, r::AR_RXCFG_ZLFDMA);
        }
    }

    pub fn filtro_de_grupos(&mut self, bajo: u32, alto: u32) {
        self.r.escribir(r::AR_MCAST_FIL0, bajo);
        self.r.escribir(r::AR_MCAST_FIL1, alto);
    }

    // --- Punto de acceso ---

    /// Programa los avisos de baliza cada `intervalo_tu` y deja preparadas sus
    /// colas.
    pub fn iniciar_balizas(&mut self, intervalo_tu: u16) {
        let tu = u32::from(intervalo_tu.max(20));
        self.colas.baliza_tu = tu;
        self.preparar_cola(COLA_BALIZA);
        self.preparar_cola(COLA_CAB);
        let periodo = tu * TU_US;
        self.fijar_tsf(0);
        let proxima = periodo;
        self.r.agrupar();
        self.r.escribir(r::AR_NEXT_TBTT_TIMER, proxima);
        self.r.escribir(r::AR_NEXT_DMA_BEACON_ALERT, proxima.saturating_sub(ADELANTO_DMA * TU_US));
        self.r.escribir(r::AR_NEXT_SWBA, proxima.saturating_sub(ADELANTO_AVISO * TU_US));
        self.r.escribir(r::AR_BEACON_PERIOD, periodo);
        self.r.escribir(r::AR_DMA_BEACON_PERIOD, periodo);
        self.r.escribir(r::AR_SWBA_PERIOD, periodo);
        self.r.soltar();
        self.r.poner(r::AR_TIMER_MODE, r::AR_TBTT_TIMER_EN | r::AR_DBA_TIMER_EN | r::AR_SWBA_TIMER_EN);
        self.fijar_modo(ModoMac::PuntoAcceso);
        self.iniciar_interrupciones();
    }

    pub fn parar_balizas(&mut self) {
        self.colas.baliza_tu = 0;
        self.r.quitar(r::AR_TIMER_MODE, r::AR_TBTT_TIMER_EN | r::AR_DBA_TIMER_EN | r::AR_SWBA_TIMER_EN);
        self.iniciar_interrupciones();
    }
}

pub const FILTRO_UNICAST: u32 = 0x0000_0001;
pub const FILTRO_GRUPOS: u32 = 0x0000_0002;
pub const FILTRO_DIFUSION: u32 = 0x0000_0004;
pub const FILTRO_CONTROL: u32 = 0x0000_0008;
pub const FILTRO_BALIZAS: u32 = 0x0000_0010;
pub const FILTRO_PROMISCUO: u32 = 0x0000_0020;
pub const FILTRO_SONDAS: u32 = 0x0000_0080;
pub const FILTRO_ERRORES_FISICOS: u32 = 0x0000_0100;
pub const FILTRO_MI_BALIZA: u32 = 0x0000_0200;
pub const FILTRO_BAR: u32 = 0x0000_0400;
pub const FILTRO_RADAR: u32 = 0x0000_2000;
pub const FILTRO_PSPOLL: u32 = 0x0000_4000;
/// Todos los grupos, sin pasar por el filtro de direcciones.
pub const FILTRO_TODO_GRUPO: u32 = 0x0000_8000;
