//! Una sola interrupción para todo. Desde la serie 9000, por MSI-X, con las
//! causas en dos registros propios; antes, por MSI o INTx y `CSR_INT`.
//!
//! Las causas se guardan en el chip aunque estén enmascaradas: quien espera algo
//! las mira directamente y no depende de que llegue el aviso.

use controlador::Fallo;

use crate::chip::Familia;
use crate::reg::*;
use crate::transporte::Transporte;

/// Lo que el chip avisó.
#[derive(Clone, Copy, Debug, Default)]
pub struct Causas {
    pub algo: bool,
    pub recibido: bool,
    pub vivo: bool,
    pub error_firmware: bool,
    pub error_chip: bool,
    /// La parte compartida con el Bluetooth falló.
    pub error_top: bool,
    pub interruptor: bool,
    /// Se apagó por calor.
    pub calor: bool,
    pub desperto: bool,
    pub fin_reinicio: bool,
    /// Terminó de copiarse un trozo de firmware.
    pub copiado: bool,
}

impl Causas {
    fn sumar(&mut self, o: Causas) {
        self.algo |= o.algo;
        self.recibido |= o.recibido;
        self.vivo |= o.vivo;
        self.error_firmware |= o.error_firmware;
        self.error_chip |= o.error_chip;
        self.error_top |= o.error_top;
        self.interruptor |= o.interruptor;
        self.calor |= o.calor;
        self.desperto |= o.desperto;
        self.fin_reinicio |= o.fin_reinicio;
        self.copiado |= o.copiado;
    }

    pub fn error(&self) -> bool {
        self.error_firmware || self.error_chip || self.error_top
    }
}

/// Qué interrupciones están abiertas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mascara {
    Nada,
    /// Solo el interruptor de radio: con el chip apagado.
    Radio,
    /// La copia del firmware (primera generación).
    Copia,
    /// El arranque desde el contexto (segunda generación).
    Contexto,
    Todas,
}

impl Transporte {
    pub(crate) fn msix(&self) -> bool {
        self.vectores.modo() == biblioteca::interfaz::ModoInterrupcion::MsiX
    }

    fn error_sw(&self) -> u32 {
        if self.mac.familia >= Familia::Bz { MHW_SW_ERR_BZ } else { MHW_SW_ERR }
    }

    /// Reparte las causas en el vector 0 y le dice al chip qué modo se usa.
    /// Se repite después de cada reinicio, que lo borra.
    pub(crate) fn repartir_causas(&mut self) -> Result<(), Fallo> {
        if !self.msix() {
            if self.mac.rfh() && self.encendido {
                self.escribir_umac(UREG_CHICK, UREG_CHICK_MSI)?;
            }
            return Ok(());
        }
        if self.encendido {
            self.escribir_umac(UREG_CHICK, UREG_CHICK_MSIX)?;
        }
        self.r.escribir32(MSIX_FH_MASCARA, !MFH_Q0);
        self.r.escribir8(MSIX_RX_IVAR, MSIX_NO_AUTOBORRA);
        // Las del FH empiezan en la entrada 0 de la tabla y las otras en la 16.
        for (base, causas) in [(0usize, MFH_TODAS & !MFH_Q0), (0x10, MHW_COMUNES | self.error_sw())] {
            for n in (0..32).filter(|n| causas >> n & 1 == 1) {
                self.r.escribir8(MSIX_IVAR + ivar(base, n), MSIX_NO_AUTOBORRA);
            }
        }
        Ok(())
    }

    pub(crate) fn abrir(&mut self, mascara: Mascara) {
        self.mascara = mascara;
        self.reponer_mascara();
    }

    pub(crate) fn cerrar(&mut self) {
        self.mascara = Mascara::Nada;
        self.reponer_mascara();
        if !self.msix() {
            self.r.escribir32(INT, u32::MAX);
            self.r.escribir32(FH_INT_STATUS, u32::MAX);
        }
        self.vistas = Causas::default();
    }

    fn reponer_mascara(&mut self) {
        if self.ausente {
            return;
        }
        if self.msix() {
            let (fh, hw) = self.abiertas_msix();
            self.r.escribir32(MSIX_FH_MASCARA, !fh);
            self.r.escribir32(MSIX_HW_MASCARA, !hw);
        } else {
            self.r.escribir32(INT_MASK, self.abiertas());
        }
        if self.mascara == Mascara::Radio && self.mac.familia >= Familia::S9000 {
            self.r.cambiar32(GP_CNTRL, 0, GP_RFKILL_WAKE);
        }
    }

    fn abiertas(&self) -> u32 {
        match self.mascara {
            Mascara::Nada => 0,
            Mascara::Radio => INT_RF_KILL,
            Mascara::Copia => INT_FH_TX,
            Mascara::Contexto => INT_ALIVE | INT_FH_RX | INT_RESET_DONE,
            Mascara::Todas => INT_TODAS,
        }
    }

    fn abiertas_msix(&self) -> (u32, u32) {
        match self.mascara {
            Mascara::Nada => (0, 0),
            Mascara::Radio => (0, MHW_RF_KILL),
            Mascara::Copia => (MFH_D2S_0, 0),
            Mascara::Contexto => (MFH_TODAS, MHW_ALIVE | MHW_RESET_DONE),
            Mascara::Todas => (MFH_TODAS, MHW_COMUNES | self.error_sw()),
        }
    }

    /// Lee y reconoce lo que haya, abierto o no, y lo suma a lo visto.
    pub(crate) fn mirar(&mut self) -> Causas {
        let c = if self.msix() { self.mirar_msix() } else { self.mirar_int() };
        if c.vivo && self.mac.gen2() {
            // El firmware acaba de configurar la recepción: ya se le puede dar
            // dónde escribir.
            self.reponer_rx();
        }
        if c.error() && self.mac.familia >= Familia::Sc && self.r.leer32(IPC_STATE) & IPC_TOP_RESET_REQ != 0 {
            self.reinicio_total = true;
        }
        self.caido |= c.error() && self.firmware_vivo;
        self.vistas.sumar(c);
        c
    }

    fn mirar_msix(&mut self) -> Causas {
        let fh = self.r.leer32(MSIX_FH_CAUSA);
        let hw = self.r.leer32(MSIX_HW_CAUSA);
        if fh == u32::MAX && hw == u32::MAX {
            self.ausente = self.r.ausente(HW_REV);
            return Causas::default();
        }
        if fh != 0 {
            self.r.escribir32(MSIX_FH_CAUSA, fh);
        }
        if hw != 0 {
            self.r.escribir32(MSIX_HW_CAUSA, hw);
        }
        Causas {
            algo: fh | hw != 0,
            recibido: fh & (MFH_Q0 | MFH_Q1) != 0,
            vivo: hw & MHW_ALIVE != 0,
            error_firmware: fh & MFH_ERROR != 0 || hw & self.error_sw() != 0,
            error_chip: hw & MHW_HW_ERR != 0,
            error_top: hw & MHW_TOP_FATAL != 0 && self.mac.familia >= Familia::Bz,
            interruptor: hw & MHW_RF_KILL != 0,
            calor: hw & MHW_CT_KILL != 0,
            desperto: hw & MHW_WAKEUP != 0,
            fin_reinicio: hw & MHW_RESET_DONE != 0,
            copiado: fh & MFH_D2S_0 != 0,
        }
    }

    fn mirar_int(&mut self) -> Causas {
        let i = self.r.leer32(INT);
        if i == u32::MAX || crate::acceso::es_basura(i) {
            self.ausente = self.r.ausente(HW_REV);
            return Causas::default();
        }
        if i != 0 {
            // Se reconocen también las que están cerradas: algunas se levantan
            // igual y no dejarían agrupar las demás.
            self.r.escribir32(INT, i);
            if i & (INT_FH_RX | INT_SW_RX) != 0 {
                self.r.escribir32(FH_INT_STATUS, FH_INT_RX);
            }
            if i & INT_FH_TX != 0 {
                self.r.escribir32(FH_INT_STATUS, FH_INT_TX);
            }
        }
        Causas {
            algo: i != 0,
            recibido: i & (INT_FH_RX | INT_SW_RX | INT_RX_PERIODIC) != 0,
            vivo: i & INT_ALIVE != 0,
            error_firmware: i & INT_SW_ERR != 0,
            error_chip: i & INT_HW_ERR != 0,
            error_top: false,
            interruptor: i & INT_RF_KILL != 0,
            calor: i & INT_CT_KILL != 0,
            desperto: i & INT_WAKEUP != 0,
            fin_reinicio: i & INT_RESET_DONE != 0,
            copiado: i & INT_FH_TX != 0,
        }
    }

    /// Atiende el aviso de la interrupción: dice qué pasó, incluido lo que se vio
    /// mientras se esperaba otra cosa, y deja lo recibido en `recoger`.
    pub fn atender(&mut self) -> Result<Causas, Fallo> {
        if !self.msix() {
            self.r.escribir32(INT_MASK, 0);
        }
        let ahora = self.mirar();
        if !self.msix() && ahora.recibido {
            // El aviso puede adelantarse a lo escrito en memoria: a los 8 ms
            // llega otro, uno solo, por si quedó algo.
            self.r.escribir8(INT_PERIODIC, 0);
            self.r.escribir8(INT_PERIODIC, 0xff);
        }
        self.leer_anillo();
        if self.msix() {
            self.r.escribir32(MSIX_AUTOMASK, 1);
        } else {
            self.reponer_mascara();
        }
        if ahora.desperto {
            self.repetir_indices();
        }
        self.vectores.confirmar(0)?;
        self.comprobar_presencia()?;
        Ok(core::mem::take(&mut self.vistas))
    }

    /// El interruptor de radio de la máquina la deja usar.
    pub fn radio_permitida(&self) -> bool {
        self.r.leer32(GP_CNTRL) & GP_RADIO_PERMITIDA != 0
    }
}

/// La entrada de una causa en la tabla de vectores.
fn ivar(base: usize, bit: u32) -> usize {
    // Las del FH de 16 en adelante ocupan las entradas 0 a 15.
    if base == 0 { (bit as usize).saturating_sub(16) } else { base + bit as usize }
}
