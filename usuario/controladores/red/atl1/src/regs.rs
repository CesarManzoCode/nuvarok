//! Registros comunes a los tres chips y lo que se hace igual en todos.

use controlador::familias::red::EstadoEnlace;
use controlador::pci::Registros;
use controlador::{Fallo, espera};
use ethernet_comun::mii::{self, Mdio};

pub const MASTER_CTRL: usize = 0x1400;
pub const MASTER_SOFT_RST: u32 = 1 << 0;
pub const MASTER_ITIMER_EN: u32 = 1 << 2;
pub const IRQ_MODU_TIMER: usize = 0x1408;
/// En L1 y L2 enciende el PHY; en L1E es el control del GPHY.
pub const PHY_ENABLE: usize = 0x140c;
pub const CMBDISDMA_TIMER: usize = 0x140e;
pub const IDLE_STATUS: usize = 0x1410;
const MDIO_CTRL: usize = 0x1414;
const MDIO_RW: u32 = 1 << 21;
const MDIO_SUP_PREAMBLE: u32 = 1 << 22;
const MDIO_START: u32 = 1 << 23;
const MDIO_BUSY: u32 = 1 << 27;
pub const MAC_CTRL: usize = 0x1480;
pub const MAC_TX_EN: u32 = 1 << 0;
pub const MAC_RX_EN: u32 = 1 << 1;
pub const MAC_TX_FLOW: u32 = 1 << 2;
pub const MAC_RX_FLOW: u32 = 1 << 3;
pub const MAC_DUPLX: u32 = 1 << 5;
pub const MAC_ADD_CRC: u32 = 1 << 6;
pub const MAC_PAD: u32 = 1 << 7;
pub const MAC_PRMLEN_SHIFT: u32 = 10;
pub const MAC_RMV_VLAN: u32 = 1 << 14;
pub const MAC_PROMIS: u32 = 1 << 15;
/// 1 = 10/100, 2 = 1000 (L1 y L1E).
pub const MAC_SPEED_SHIFT: u32 = 20;
pub const MAC_MC_ALL: u32 = 1 << 25;
pub const MAC_BC_EN: u32 = 1 << 26;
pub const MAC_IPG_IFG: usize = 0x1484;
const MAC_STA_ADDR: usize = 0x1488;
pub const RX_HASH_TABLE: usize = 0x1490;
pub const MAC_HALF_DUPLX: usize = 0x1498;
pub const MTU_REG: usize = 0x149c;
pub const WOL_CTRL: usize = 0x14a0;
pub const WOL_MAGIC: u32 = 1 << 2 | 1 << 3;
pub const WOL_ENLACE: u32 = 1 << 4 | 1 << 5;
pub const SRAM_RXF_LEN: usize = 0x1524;
pub const LOAD_PTR: usize = 0x1534;
pub const DESC_BASE_HI: usize = 0x1540;
pub const DMA_CTRL: usize = 0x15c0;
pub const ISR: usize = 0x1600;
pub const IMR: usize = 0x1604;
pub const ISR_SMB: u32 = 1 << 0;
pub const ISR_GPHY: u32 = 1 << 12;
pub const ISR_PHY_LINKDOWN: u32 = 1 << 28;
pub const ISR_DIS_INT: u32 = 1 << 31;
/// Separación entre tramas: IPG 0x60, IFG mínimo 0x50, ventanas 0x40 y 0x60.
pub const IPG_VALOR: u32 = 0x60 | 0x50 << 8 | 0x40 << 16 | 0x60 << 24;
/// Ventana de colisión 0x37, 15 reintentos, retroceso 0xa y JAM 7.
pub const HALF_DUPLX_VALOR: u32 = 0x37 | 0xf << 12 | 1 << 16 | 0xa << 20 | 7 << 24;

pub const PHY_IER: u8 = 0x12;
pub const PHY_ISR: u8 = 0x13;
const PHY_PSSR: u8 = 0x11;
pub const PHY_DBG_DIR: u8 = 0x1d;
pub const PHY_DBG_DATO: u8 = 0x1e;

pub struct Phy<'a>(pub &'a Registros);

impl Phy<'_> {
    fn orden(&mut self, valor: u32) -> Result<u16, Fallo> {
        let r = self.0;
        r.escribir32(MDIO_CTRL, valor | MDIO_SUP_PREAMBLE | MDIO_START);
        r.asentar(MDIO_CTRL);
        espera::exigir("una orden al PHY", 2_000, || r.leer32(MDIO_CTRL) & (MDIO_START | MDIO_BUSY) == 0)?;
        Ok(r.leer32(MDIO_CTRL) as u16)
    }
}

impl Mdio for Phy<'_> {
    fn leer(&mut self, registro: u8) -> Result<u16, Fallo> {
        self.orden(MDIO_RW | u32::from(registro & 0x1f) << 16)
    }

    fn escribir(&mut self, registro: u8, valor: u16) -> Result<(), Fallo> {
        self.orden(u32::from(registro & 0x1f) << 16 | u32::from(valor)).map(drop)
    }
}

pub fn leer_mac(r: &Registros) -> [u8; 6] {
    let bajo = r.leer32(MAC_STA_ADDR).to_be_bytes();
    let alto = (r.leer32(MAC_STA_ADDR + 4) as u16).to_be_bytes();
    [alto[0], alto[1], bajo[0], bajo[1], bajo[2], bajo[3]]
}

pub fn poner_mac(r: &Registros, m: [u8; 6]) {
    r.escribir32(MAC_STA_ADDR, u32::from_be_bytes([m[2], m[3], m[4], m[5]]));
    r.escribir32(MAC_STA_ADDR + 4, u32::from(u16::from_be_bytes([m[0], m[1]])));
}

pub fn leer_enlace(r: &Registros) -> Result<EstadoEnlace, Fallo> {
    let mut phy = Phy(r);
    phy.leer(mii::BMSR)?;
    let bmsr = phy.leer(mii::BMSR)?;
    if bmsr & 4 == 0 || bmsr == u16::MAX {
        return Ok(EstadoEnlace::default());
    }
    let s = phy.leer(PHY_PSSR)?;
    let velocidad = match s >> 14 {
        0 => 10,
        1 => 100,
        2 => 1000,
        _ => return Ok(EstadoEnlace::default()),
    };
    // Velocidad y dúplex todavía sin resolver.
    if s & 0x0800 == 0 {
        return Ok(EstadoEnlace::default());
    }
    Ok(EstadoEnlace { arriba: true, velocidad, duplex: if s & 0x2000 != 0 { 2 } else { 1 } })
}

/// La forma en que estos chips guardan la etiqueta de VLAN.
pub fn vlan_al_chip(v: u16) -> u16 {
    v << 4 | v >> 13 | (v >> 9) & 0x8
}

pub fn vlan_del_chip(v: u16) -> u16 {
    v >> 4 | (v & 7) << 13 | (v & 8) << 9
}
