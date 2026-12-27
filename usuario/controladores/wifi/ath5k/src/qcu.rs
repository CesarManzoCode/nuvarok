//! Las colas de envío (QCU y DCU), el DMA y las interrupciones (I-096).
//!
//! Las colas 0 a 3 son las de datos, en el orden de las categorías de acceso;
//! la 8 lleva lo de grupo que sale tras la baliza y la 9 la baliza. El AR5210
//! solo tiene dos: datos y baliza.

use atheros_hal::acceso::sm;
use controlador::Fallo;
use controlador::espera;
use controlador::familias::wifi::Edca;

use crate::chip::{Chip, Gen, SREV_2414, SREV_5211};
use crate::regs as r;

pub const COLAS_DATOS: usize = 4;
pub const COLA_GRUPO: usize = 8;
pub const COLA_BALIZA: usize = 9;
pub const COLAS: usize = 10;

/// Las causas de interrupción, con las posiciones del registro ISR; `FALLO`
/// reúne los errores del bus.
pub mod causa {
    pub const RX_OK: u32 = 0x0000_0001;
    pub const RX_ERROR: u32 = 0x0000_0004;
    pub const RX_FIN: u32 = 0x0000_0010;
    pub const RX_DESBORDE: u32 = 0x0000_0020;
    pub const TX_OK: u32 = 0x0000_0040;
    pub const TX_DESCRIPTOR: u32 = 0x0000_0080;
    pub const TX_ERROR: u32 = 0x0000_0100;
    pub const TX_FIN: u32 = 0x0000_0400;
    pub const TX_CORTO: u32 = 0x0000_0800;
    pub const MIB: u32 = 0x0000_1000;
    pub const BALIZA: u32 = 0x0001_0000;
    pub const FALLO: u32 = 0x4000_0000;
    pub const DE_TX: u32 = TX_OK | TX_DESCRIPTOR | TX_ERROR | TX_FIN | TX_CORTO;
}

const PLAZO_DMA_US: u64 = 100_000;
const UMBRAL_MAXIMO: u32 = 37;

#[derive(Clone, Copy, Default)]
struct Cola {
    activa: bool,
    aifs: u32,
    cw_min: u32,
    cw_max: u32,
    /// Lo que puede durar una ráfaga, en microsegundos.
    rafaga: u32,
    sin_retroceso: bool,
}

pub struct Colas {
    cola: [Cola; COLAS],
    /// Cuánto de la ventana tras la baliza queda para lo de grupo, en TU.
    listo_grupo: u32,
    imr: u32,
}

impl Default for Colas {
    fn default() -> Colas {
        let mut c = Colas { cola: [Cola::default(); COLAS], listo_grupo: 80, imr: 0 };
        for (i, e) in Edca::POR_OMISION.iter().enumerate().take(COLAS_DATOS) {
            c.poner_edca(i, e);
        }
        c.cola[COLA_GRUPO] = Cola { activa: true, aifs: 2, cw_min: 15, cw_max: 1023, ..Cola::default() };
        c.cola[COLA_BALIZA] = Cola { activa: true, aifs: 2, cw_min: 15, cw_max: 1023, ..Cola::default() };
        c
    }
}

/// La ventana redondeada a la siguiente potencia de dos menos uno.
fn ventana(v: u32) -> u32 {
    (v.min(1023) + 1).next_power_of_two() - 1
}

impl Colas {
    /// Los parámetros de acceso de una cola de datos.
    pub fn poner_edca(&mut self, cola: usize, e: &Edca) {
        if cola >= COLAS_DATOS {
            return;
        }
        self.cola[cola] = Cola {
            activa: true,
            aifs: u32::from(e.aifsn).min(255),
            cw_min: ventana(u32::from(e.cw_min)),
            cw_max: ventana(u32::from(e.cw_max)),
            rafaga: u32::from(e.txop).saturating_mul(32).min(0xf_ffff),
            // El vídeo y la voz no hacen la espera al azar tras cada trama.
            sin_retroceso: cola >= 2,
        };
    }

    /// Los parámetros de las colas de baliza según el modo.
    pub fn para_punto(&mut self, intervalo: u32) {
        self.cola[COLA_BALIZA] = Cola { activa: true, ..Cola::default() };
        self.listo_grupo = intervalo.saturating_mul(80) / 100;
    }
}

impl Chip {
    /// La cola del chip que corresponde a una cola lógica.
    fn fisica(&self, cola: usize) -> usize {
        match self.ver {
            Gen::Ar5210 => usize::from(cola >= COLA_GRUPO),
            _ => cola,
        }
    }

    fn escribir_cola(&mut self, q: usize) {
        let c = self.colas.cola[q];
        if !c.activa {
            return;
        }
        if self.ver == Gen::Ar5210 {
            // Un solo juego de parámetros para los datos.
            if q == 1 {
                self.r.escribir(
                    r::NODCU_RETRY_LMT,
                    c.cw_min << r::NODCU_RETRY_LMT_CW_MIN_S
                        | sm(4, r::NODCU_RETRY_LMT_SLG_RETRY)
                        | sm(7, r::NODCU_RETRY_LMT_SSH_RETRY)
                        | sm(4, r::NODCU_RETRY_LMT_LG_RETRY)
                        | sm(7, r::NODCU_RETRY_LMT_SH_RETRY),
                );
            }
            return;
        }
        let salto = (q as u32) << 2;
        let bit = 1u32 << q;
        self.r.escribir(
            r::DCU_LCL_IFS_BASE + salto,
            sm(c.cw_min, r::DCU_LCL_IFS_CW_MIN) | sm(c.cw_max, r::DCU_LCL_IFS_CW_MAX) | sm(c.aifs, r::DCU_LCL_IFS_AIFS),
        );
        self.r.escribir(
            r::DCU_RETRY_LMT_BASE + salto,
            sm(4, r::DCU_RETRY_LMT_RTS) | sm(4, r::DCU_RETRY_LMT_STA_RTS) | sm(7, r::DCU_RETRY_LMT_STA_DATA),
        );
        let dcu = r::DCU_MISC_BASE + salto;
        let qcu = r::QCU_MISC_BASE + salto;
        self.r.poner(dcu, r::DCU_MISC_FRAG_WAIT);
        if self.srev < SREV_5211 {
            self.r.poner(dcu, r::DCU_MISC_SEQNUM_CTL);
        }
        if c.rafaga != 0 {
            self.r.escribir(r::DCU_CHAN_TIME_BASE + salto, sm(c.rafaga, r::DCU_CHAN_TIME_DUR) | r::DCU_CHAN_TIME_ENABLE);
        }
        if c.sin_retroceso {
            self.r.escribir(dcu, r::DCU_MISC_POST_FR_BKOFF_DIS);
        }
        if q == COLA_BALIZA {
            self.r.poner(qcu, r::QCU_MISC_FRSHED_DBA_GT | r::QCU_MISC_CBREXP_BCN_DIS | r::QCU_MISC_BCN_ENABLE);
            self.r.poner(
                dcu,
                r::DCU_MISC_ARBLOCK_CTL_GLOBAL << r::DCU_MISC_ARBLOCK_CTL_S
                    | r::DCU_MISC_ARBLOCK_IGNORE
                    | r::DCU_MISC_POST_FR_BKOFF_DIS
                    | r::DCU_MISC_BCN_ENABLE,
            );
        } else if q == COLA_GRUPO {
            self.r.poner(qcu, r::QCU_MISC_FRSHED_DBA_GT | r::QCU_MISC_CBREXP_DIS | r::QCU_MISC_CBREXP_BCN_DIS);
            // La respuesta a la baliza empieza 8 TU antes por programa.
            let listo = self.colas.listo_grupo.saturating_sub(8).saturating_mul(1024);
            self.r.escribir(r::QCU_RDYTIMECFG_BASE + salto, listo & 0x00ff_ffff | r::QCU_RDYTIMECFG_ENABLE);
            self.r.poner(dcu, r::DCU_MISC_ARBLOCK_CTL_GLOBAL << r::DCU_MISC_ARBLOCK_CTL_S);
        }
        self.r.escribir(r::DCU_QCUMASK_BASE + salto, bit);
    }

    /// Los avisos por cola: fin de descriptor y errores.
    fn escribir_avisos_de_cola(&mut self) {
        if self.ver == Gen::Ar5210 {
            return;
        }
        let activas = (0..COLAS).filter(|&q| self.colas.cola[q].activa).fold(0u32, |m, q| m | 1 << q);
        self.r.escribir(r::SIMR0, sm(activas, r::SIMR0_QCU_TXOK) | sm(activas, r::SIMR0_QCU_TXDESC));
        self.r.escribir(r::SIMR1, sm(activas, r::SIMR1_QCU_TXERR) | sm(activas, r::SIMR1_QCU_TXEOL));
        self.r.fijar_campo(r::SIMR2, r::SIMR2_QCU_TXURN, activas);
        self.r.escribir(r::SIMR3, 0);
        self.r.escribir(r::SIMR4, 0);
        self.r.escribir(r::TXNOFRM, 0);
    }

    /// Reescribe los parámetros de una cola de datos.
    pub fn aplicar_cola(&mut self, q: usize) {
        if q < COLAS {
            self.escribir_cola(q);
        }
    }

    pub fn colas_iniciar(&mut self) {
        for q in 0..COLAS {
            self.escribir_cola(q);
        }
        self.escribir_avisos_de_cola();
        self.espacios_entre_tramas();
    }

    /// Entrega a la cola la lista de descriptores que empieza en `direccion` y
    /// la arranca. La cola tiene que estar parada o sin lista.
    pub fn arrancar_cola(&mut self, cola: usize, direccion: u32) -> Result<(), Fallo> {
        let q = self.fisica(cola);
        if self.ver == Gen::Ar5210 {
            self.r.escribir(if q == 0 { r::NOQCU_TXDP0 } else { r::NOQCU_TXDP1 }, direccion);
            let mut cr = r::CR_TXE0;
            if q == 1 {
                cr = r::CR_TXE1;
                self.r.escribir(r::BSR, r::BSR_SNPTQ1V | r::BSR_SNPBDMAE);
            }
            self.r.poner(r::CR, cr);
            return Ok(());
        }
        let bit = 1u32 << q;
        if self.r.leer(r::QCU_TXD) & bit != 0 {
            return Err(Fallo::protocolo("la cola de envío está inhabilitada"));
        }
        // Con la cola activa el chip no admite otra lista.
        if self.r.leer(r::QCU_TXE) & bit != 0 {
            return Err(Fallo::protocolo("la cola de envío sigue activa"));
        }
        self.r.escribir(r::QCU_TXDP_BASE + ((q as u32) << 2), direccion);
        self.r.escribir(r::QCU_TXE, bit);
        Ok(())
    }

    /// Cuántas tramas le quedan a la cola.
    pub fn cola_pendientes(&mut self, cola: usize) -> u32 {
        let q = self.fisica(cola);
        if self.ver == Gen::Ar5210 {
            return 0;
        }
        let n = self.r.leer(r::QCU_STS_BASE + ((q as u32) << 2)) & r::QCU_STS_FRMPENDCNT;
        if n == 0 && self.r.leer(r::QCU_TXE) & (1 << q) != 0 { 1 } else { n }
    }

    /// Para la cola y espera a que suelte el DMA.
    pub fn parar_cola(&mut self, cola: usize) -> Result<(), Fallo> {
        let q = self.fisica(cola);
        if self.ver == Gen::Ar5210 {
            let cr = if q == 0 { r::CR_TXD0 } else { r::CR_TXD1 };
            if q == 1 {
                self.r.escribir(r::BSR, 0);
            }
            self.r.poner(r::CR, cr);
            return Ok(());
        }
        let bit = 1u32 << q;
        let salto = (q as u32) << 2;
        let qcu = r::QCU_MISC_BASE + salto;
        self.r.poner(qcu, r::QCU_MISC_DCU_EARLY);
        self.r.escribir(r::QCU_TXD, bit);
        let parada = espera::hasta(PLAZO_DMA_US, || self.r.leer(r::QCU_TXE) & bit == 0);
        let estado = r::QCU_STS_BASE + salto;
        let mut vacia = espera::hasta(PLAZO_DMA_US, || self.r.leer(estado) & r::QCU_STS_FRMPENDCNT == 0);
        // Desde el AR2414 una trama puede quedarse esperando el canal: se
        // fuerza un periodo de silencio para que la suelte.
        if !vacia && self.mac_version() >= SREV_2414 >> 4 {
            self.r.escribir(r::QUIET_CTL2, sm(100, r::QUIET_CTL2_QT_PER) | sm(10, r::QUIET_CTL2_QT_DUR));
            let bajo = self.por_gen(r::TSF_L32_5210, r::TSF_L32_5211);
            let proximo = self.r.leer(bajo) >> 10;
            self.r.escribir(r::QUIET_CTL1, r::QUIET_CTL1_QT_EN | sm(proximo, r::QUIET_CTL1_NEXT_QT_TSF));
            self.r.poner(r::DIAG_SW_5211, r::DIAG_SW_CHANNEL_IDLE_HIGH);
            espera::pausa_us(400);
            self.r.quitar(r::QUIET_CTL1, r::QUIET_CTL1_QT_EN);
            vacia = espera::hasta(PLAZO_DMA_US, || self.r.leer(estado) & r::QCU_STS_FRMPENDCNT == 0);
            self.r.quitar(r::DIAG_SW_5211, r::DIAG_SW_CHANNEL_IDLE_HIGH);
        }
        self.r.quitar(qcu, r::QCU_MISC_DCU_EARLY);
        self.r.escribir(r::QCU_TXD, 0);
        if parada && vacia { Ok(()) } else { Err(Fallo::plazo("una cola de envío no se detuvo")) }
    }

    /// Sube el umbral con que se empieza a transmitir, tras quedarse corto.
    pub fn subir_umbral_de_envio(&mut self) {
        if self.ver == Gen::Ar5210 {
            let v = self.r.leer(r::TRIG_LVL);
            self.r.escribir(r::TRIG_LVL, v + (UMBRAL_MAXIMO.saturating_sub(v)) / 2);
            return;
        }
        let v = self.r.campo(r::TXCFG, r::TXCFG_TXFULL);
        self.r.fijar_campo(r::TXCFG, r::TXCFG_TXFULL, v + UMBRAL_MAXIMO.saturating_sub(v) / 2);
    }

    pub fn empezar_rx_dma(&mut self, direccion: u32) {
        self.r.escribir(r::RXDP, direccion);
        self.r.escribir(r::CR, r::CR_RXE);
        self.r.leer(r::CR);
    }

    /// Reanuda la recepción sin mover la lista.
    pub fn seguir_rx_dma(&mut self) {
        self.r.escribir(r::CR, r::CR_RXE);
    }

    pub fn parar_rx_dma(&mut self) -> Result<(), Fallo> {
        self.r.escribir(r::CR, r::CR_RXD);
        if espera::hasta(PLAZO_DMA_US, || self.r.leer(r::CR) & r::CR_RXE == 0) {
            Ok(())
        } else {
            Err(Fallo::plazo("la recepción no se detuvo"))
        }
    }

    pub fn dma_iniciar(&mut self) {
        if self.ver != Gen::Ar5210 {
            self.r.fijar_campo(r::TXCFG, r::TXCFG_SDMAMR, r::DMASIZE_128B);
            self.r.fijar_campo(r::RXCFG, r::RXCFG_SDMAMW, r::DMASIZE_128B);
        }
        let imr = self.colas.imr;
        self.interrupciones(imr);
    }

    /// Fija qué causas interrumpen; con 0 se cierran.
    pub fn interrupciones(&mut self, causas: u32) {
        self.r.escribir(r::IER, r::IER_DISABLE);
        self.r.leer(r::IER);
        self.colas.imr = causas;
        let mut imr = causas & !causa::FALLO;
        if self.ver == Gen::Ar5210 {
            if causas & causa::FALLO != 0 {
                imr |= r::ISR_SSERR | r::ISR_MCABT | r::ISR_HIUERR | r::ISR_DPERR;
            }
            self.r.escribir(r::IMR, imr);
        } else {
            let mut simr2 = self.r.leer(r::SIMR2) & r::SIMR2_QCU_TXURN;
            if causas & causa::FALLO != 0 {
                imr |= r::IMR_HIUERR;
                simr2 |= r::SIMR2_MCABT | r::SIMR2_SSERR | r::SIMR2_DPERR;
            }
            self.r.escribir(r::PIMR, imr);
            self.r.escribir(r::SIMR2, simr2);
        }
        self.r.escribir(r::RXNOFRM, 0);
        if causas != 0 {
            self.r.escribir(r::IER, r::IER_ENABLE);
            self.r.leer(r::IER);
        }
    }

    pub fn hay_interrupcion(&mut self) -> bool {
        self.r.leer(r::INTPEND) == 1
    }

    /// Lee y reconoce las causas pendientes. `None` si el chip ya no está.
    pub fn leer_interrupciones(&mut self) -> Option<u32> {
        if self.ver == Gen::Ar5210 {
            let isr = self.r.leer(r::ISR);
            if isr == u32::MAX {
                return None;
            }
            let fallo = isr & (r::ISR_SSERR | r::ISR_MCABT | r::ISR_DPERR | r::ISR_HIUERR) != 0;
            return Some(isr & 0x0001_ffff | if fallo { causa::FALLO } else { 0 });
        }
        let pisr = self.r.leer(r::PISR);
        if pisr == u32::MAX {
            return None;
        }
        let secundarios = [r::SISR0, r::SISR1, r::SISR2, r::SISR3, r::SISR4];
        let vistos = secundarios.map(|reg| self.r.leer(reg));
        for (reg, v) in secundarios.into_iter().zip(vistos) {
            self.r.escribir(reg, v);
        }
        self.r.escribir(r::PISR, pisr & !r::ISR_BITS_FROM_SISRS | pisr & causa::DE_TX);
        self.r.leer(r::PISR);
        let fallo = pisr & r::ISR_HIUERR != 0;
        Some(pisr & 0x0001_ffff | if fallo { causa::FALLO } else { 0 })
    }

    /// Calla el chip: sin interrupciones, sin recibir y con las colas paradas.
    pub fn dma_parar(&mut self) -> Result<(), Fallo> {
        self.interrupciones(0);
        let mut fin = self.parar_rx_dma();
        if self.ver == Gen::Ar5210 {
            self.r.leer(r::ISR);
        } else {
            self.r.escribir(r::PISR, u32::MAX);
        }
        for q in [0, 1, 2, 3, COLA_GRUPO, COLA_BALIZA] {
            if self.colas.cola[q].activa {
                fin = fin.and(self.parar_cola(q));
            }
        }
        fin
    }
}

impl Chip {
    /// El descriptor en que está trabajando la recepción.
    pub fn rx_dma_actual(&mut self) -> u32 {
        self.r.leer(r::RXDP)
    }
}
