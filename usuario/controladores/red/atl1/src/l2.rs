//! L2 (100 Mb): un anillo de bytes de envío (TXD) donde la trama va tras una
//! palabra de cabecera, otro de resultados (TXS) y recibidas en casillas fijas
//! de 1536 bytes (RXD).

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::familias::red::{
    Capacidades, Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Suma, Trama, velocidades,
};
use controlador::pci::{Anillo, Coherente, Dma, Registros, dma};
use ethernet_comun::mii::Mdio;

use crate::Motor;
use crate::regs::*;

const PCIE_DLL_TX_CTRL1: usize = 0x1104;
const PCIE_PHYMISC: usize = 0x1000;
const LTSSM_TEST_MODE: usize = 0x12fc;
const TXD_ADDR_LO: usize = 0x1544;
const TXD_SIZE: usize = 0x1548;
const TXS_ADDR_LO: usize = 0x154c;
const TXS_SIZE: usize = 0x1550;
const RXD_ADDR_LO: usize = 0x1554;
const RXD_NUM: usize = 0x1558;
const DMAR: usize = 0x1580;
const TX_CUT_THRESH: usize = 0x1590;
const DMAW: usize = 0x15a0;
const PAUSE_ON_TH: usize = 0x15a8;
const PAUSE_OFF_TH: usize = 0x15aa;
const MB_TXD_WR: usize = 0x15f0;
const MB_RXD_RD: usize = 0x15f4;
const STS_RXD_OV: usize = 0x1704;
const STS_RXS_OV: usize = 0x1708;

/// El reloj de 25 MHz sale del PHY.
const MAC_CLK_PHY: u32 = 1 << 27;
/// Búfer de reintento en semidúplex, en unidades de 32 bytes.
const MAC_RETRY_BUF: u32 = 2 << 28;

const ISR_MANUAL: u32 = 1 << 1;
const ISR_DMA_TO: u32 = 1 << 9 | 1 << 10;
const ISR_PHY: u32 = 1 << 11;
const ISR_TS: u32 = 1 << 16;
const ISR_RS: u32 = 1 << 17;

const TXD: usize = 8 * 1024;
const TXS: usize = 64;
const RXD: usize = 64;
const RXD_PASO: usize = 1536;
/// Hace que los datos tras los 8 bytes de estado queden alineados a 128.
const RXD_INICIO: usize = 120;

pub struct L2 {
    txd: Coherente,
    txs: Coherente,
    rxd: Coherente,
    tx: Anillo,
    ocupa: [usize; TXS],
    txd_sig: usize,
    txd_usado: usize,
    rx_sig: usize,
    fallidos: u64,
    colisiones: u64,
    perdidas: [u64; 2],
}

impl L2 {
    pub fn nuevo(dma32: &Dma) -> Result<L2, Fallo> {
        Ok(L2 {
            txd: dma32.coherente(TXD)?,
            txs: dma32.coherente(TXS * 4)?,
            rxd: dma32.coherente(RXD_INICIO + RXD * RXD_PASO)?,
            tx: Anillo::nuevo(TXS),
            ocupa: [0; TXS],
            txd_sig: 0,
            txd_usado: 0,
            rx_sig: 0,
            fallidos: 0,
            colisiones: 0,
            perdidas: [0; 2],
        })
    }

    /// Copia en el anillo de bytes de envío, dando la vuelta al final.
    fn copiar(&self, en: usize, datos: &[u8]) {
        let primero = datos.len().min(TXD - en);
        self.txd.copiar_a(en, &datos[..primero]);
        self.txd.copiar_a(0, &datos[primero..]);
    }
}

impl Motor for L2 {
    fn nombre(&self) -> &'static str {
        "Attansic L2"
    }

    fn gigabit(&self) -> bool {
        false
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: 1500,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: velocidades::M10 | velocidades::M100,
            despierta_magico: true,
            ..Capacidades::default()
        }
    }

    fn mascara(&self) -> u32 {
        ISR_MANUAL | ISR_DMA_TO | ISR_PHY | ISR_PHY_LINKDOWN | ISR_TS | ISR_RS
    }

    fn errores(&self) -> u32 {
        ISR_DMA_TO | ISR_PHY_LINKDOWN
    }

    fn preparar_phy(&self, r: &Registros, phy: &mut Phy<'_>) -> Result<(), Fallo> {
        r.escribir32(LTSSM_TEST_MODE, 0x6500);
        r.escribir32(PCIE_DLL_TX_CTRL1, 0x568);
        r.escribir16(PHY_ENABLE, 1);
        controlador::espera::pausa_ms(1);
        // Sale del ahorro de energía del PHY.
        phy.escribir(PHY_DBG_DIR, 0)?;
        let v = phy.leer(PHY_DBG_DATO)?;
        if v & 0x1000 != 0 {
            phy.escribir(PHY_DBG_DATO, v & !0x1000)?;
        }
        controlador::espera::pausa_ms(1);
        phy.escribir(PHY_IER, 0x0c00)
    }

    fn programar(&mut self, r: &Registros, _aparato: &Aparato, mtu: usize) -> Result<(), Fallo> {
        self.tx.vaciar();
        (self.txd_sig, self.txd_usado, self.rx_sig) = (0, 0, 0);
        for c in [&self.txd, &self.txs, &self.rxd] {
            c.poner_cero(0, c.largo());
        }
        dma::publicar();
        r.escribir32(DESC_BASE_HI, (self.txd.bus() >> 32) as u32);
        r.escribir32(TXD_ADDR_LO, self.txd.bus() as u32);
        r.escribir32(TXS_ADDR_LO, self.txs.bus() as u32);
        r.escribir32(RXD_ADDR_LO, self.rxd.bus_en(RXD_INICIO) as u32);
        r.escribir16(TXD_SIZE, (TXD / 4) as u16);
        r.escribir16(TXS_SIZE, TXS as u16);
        r.escribir16(RXD_NUM, RXD as u16);
        r.escribir32(MAC_IPG_IFG, IPG_VALOR);
        r.escribir32(MAC_HALF_DUPLX, HALF_DUPLX_VALOR);
        r.escribir16(IRQ_MODU_TIMER, 100);
        r.escribir32(MASTER_CTRL, MASTER_ITIMER_EN);
        // Unos 100 ms.
        r.escribir16(CMBDISDMA_TIMER, 50_000);
        r.escribir32(MTU_REG, (mtu + ethernet_comun::SOBRECARGA) as u32);
        r.escribir32(TX_CUT_THRESH, 0x177);
        r.escribir16(PAUSE_ON_TH, (RXD / 8 * 7) as u16);
        r.escribir16(PAUSE_OFF_TH, (RXD / 12) as u16);
        r.escribir16(MB_TXD_WR, 0);
        r.escribir16(MB_RXD_RD, 0);
        r.escribir8(DMAR, 1);
        r.escribir8(DMAW, 1);
        Ok(())
    }

    fn mac_propio(&self, _enlace: EstadoEnlace) -> u32 {
        MAC_CLK_PHY | MAC_RETRY_BUF
    }

    fn cambiar_mtu(&mut self, _dma: &Dma, _mtu: usize) -> Result<(), Fallo> {
        Ok(())
    }

    fn pendientes(&self) -> (usize, usize) {
        (self.tx.en_uso(), self.tx.cola().unwrap_or(0))
    }

    fn recoger_envios(&mut self, _regs: &Registros) {
        while let Some(i) = self.tx.cola() {
            let estado = self.txs.leer32(i * 4);
            if estado & 1 << 31 == 0 {
                break;
            }
            dma::recoger();
            self.txs.escribir(i * 4, 0u32);
            if estado & 1 << 16 == 0 {
                self.fallidos += 1;
            }
            if estado & (1 << 25 | 1 << 26) != 0 {
                self.colisiones += 1;
            }
            self.txd_usado = self.txd_usado.saturating_sub(self.ocupa[i % TXS]);
            self.tx.soltar();
        }
    }

    fn enviar(&mut self, r: &Registros, envio: &Envio<'_>, _mtu: usize) -> Result<(), ErrorTx> {
        if envio.suma.is_some() || envio.segmentar.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let n = envio.datos.len();
        let ocupa = 4 + n.next_multiple_of(4);
        if ocupa + 4 > TXD - self.txd_usado || self.tx.libres() == 0 {
            return Err(ErrorTx::ColaLlena);
        }
        let mut cabecera = n as u32;
        if let Some(v) = envio.vlan {
            cabecera |= 1 << 15 | u32::from(vlan_al_chip(v)) << 16;
        }
        let i = self.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
        self.txs.escribir(i * 4, 0u32);
        self.txd.escribir(self.txd_sig, cabecera);
        self.copiar((self.txd_sig + 4) % TXD, envio.datos);
        self.ocupa[i % TXS] = ocupa;
        self.txd_usado += ocupa;
        self.txd_sig = (self.txd_sig + ocupa) % TXD;
        dma::publicar();
        r.escribir16(MB_TXD_WR, (self.txd_sig / 4) as u16);
        Ok(())
    }

    fn recibir(&mut self, r: &Registros, _mtu: usize, tramas: &mut Vec<Trama>, errores: &mut u64) -> bool {
        let mut hubo = false;
        let mut quedan = true;
        for _ in 0..RXD {
            let d = RXD_INICIO + self.rx_sig * RXD_PASO;
            let estado = self.rxd.leer32(d);
            if estado & 1 << 31 == 0 {
                quedan = false;
                break;
            }
            dma::recoger();
            let etiqueta = self.rxd.leer32(d + 4) as u16;
            let largo = (estado & 0x7ff) as usize;
            if estado & 1 << 16 != 0 && (60..=RXD_PASO - 8).contains(&largo) {
                let mut datos = alloc::vec![0; largo - 4];
                self.rxd.copiar_de(d + 8, &mut datos);
                let vlan = (estado & 1 << 27 != 0).then(|| vlan_del_chip(etiqueta));
                tramas.push(Trama { datos, suma: Suma::SinComprobar, vlan, cola: 0 });
            } else {
                *errores += 1;
            }
            self.rxd.escribir(d, 0u32);
            self.rx_sig = (self.rx_sig + 1) % RXD;
            hubo = true;
        }
        if hubo {
            dma::publicar();
            r.escribir16(MB_RXD_RD, self.rx_sig as u16);
        }
        quedan
    }

    fn sumar_estadisticas(&mut self, r: &Registros) {
        // Contadores del chip: se muestran tal cual los lleva.
        self.perdidas = [u64::from(r.leer32(STS_RXD_OV)), u64::from(r.leer32(STS_RXS_OV))];
    }

    fn reportar(&self, c: &mut Contadores) {
        c.tx_errores += self.fallidos;
        c.otros.push((String::from("colisiones tardías o excesivas"), self.colisiones));
        c.otros.push((String::from("registro de perdidas por RXD lleno"), self.perdidas[0]));
        c.otros.push((String::from("registro de perdidas por RXS lleno"), self.perdidas[1]));
    }

    fn dormir(&mut self, r: &Registros, despertar: Despertar, e: EstadoEnlace) -> Result<(), Fallo> {
        if !despertar.magico {
            r.escribir32(WOL_CTRL, 0);
            r.escribir16(PHY_ENABLE, 0);
            return Ok(());
        }
        r.escribir32(WOL_CTRL, WOL_MAGIC);
        let mut c = MAC_RX_EN | MAC_CLK_PHY | MAC_RETRY_BUF | MAC_ADD_CRC | MAC_PAD | MAC_BC_EN | 7 << MAC_PRMLEN_SHIFT;
        if e.duplex == 2 {
            c |= MAC_DUPLX;
        }
        r.escribir32(MAC_CTRL, c);
        r.cambiar32(PCIE_PHYMISC, 0, 1 << 2);
        r.cambiar32(PCIE_DLL_TX_CTRL1, 0, 1 << 10);
        Ok(())
    }
}
