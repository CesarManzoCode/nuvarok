//! Registros y descriptores de Atheros AR813x y AR815x (`atl1c`). Fuentes en
//! la investigación I-080.

pub const PCIE_LINKCTL: u32 = 0x10;

pub const TWSI_CTRL: usize = 0x218;
pub const TWSI_SW_LDSTART: u32 = 1 << 11;
pub const PM_CTRL: usize = 0x12f8;
pub const PM_MAC_ASPM_CHK: u32 = 1 << 30;
pub const PM_SA_DLY: u32 = 1 << 29;
pub const PM_HOTRST: u32 = 1 << 31;
pub const PM_PM_REQ_SHIFT: u32 = 20;
pub const PM_TXL1_AFTER_L0S: u32 = 1 << 19;
pub const PM_L1_TM_SHIFT: u32 = 16;
pub const PM_RCVR_WT: u32 = 1 << 15;
pub const PM_CLK_SWH_L1: u32 = 1 << 13;
pub const PM_ASPM_L0S: u32 = 1 << 12;
pub const PM_SERDES_BUFS_RX: u32 = 1 << 7;
pub const PM_SERDES_PD_EX_L1: u32 = 1 << 6;
pub const PM_SERDES_PLL_L1: u32 = 1 << 5;
pub const PM_SERDES_L1: u32 = 1 << 4;
pub const PM_ASPM_L1: u32 = 1 << 3;

pub const MASTER_CTRL: usize = 0x1400;
pub const MASTER_SOFT_RST: u32 = 1 << 0;
pub const MASTER_OOB_DIS: u32 = 1 << 6;
pub const MASTER_SA_TIMER_EN: u32 = 1 << 7;
pub const MASTER_TX_ITIMER_EN: u32 = 1 << 10;
pub const MASTER_RX_ITIMER_EN: u32 = 1 << 11;
pub const MASTER_INT_RDCLR: u32 = 1 << 14;
pub const IRQ_MODRT_TIMER: usize = 0x1408;
pub const GPHY_CTRL: usize = 0x140c;
pub const GPHY_EXT_RESET: u32 = 1 << 0;
pub const GPHY_GATE_25M: u32 = 1 << 5;
pub const GPHY_PHY_IDDQ: u32 = 1 << 7;
pub const GPHY_HIB_EN: u32 = 1 << 10;
pub const GPHY_HIB_PULSE: u32 = 1 << 11;
pub const GPHY_SEL_ANA_RST: u32 = 1 << 12;
pub const GPHY_PWDOWN_HW: u32 = 1 << 14;
pub const IDLE_STATUS: usize = 0x1410;
pub const IDLE_RXMAC: u32 = 1 << 0;
pub const IDLE_TXMAC: u32 = 1 << 1;
pub const IDLE_RXQ: u32 = 1 << 2;
pub const IDLE_TXQ: u32 = 1 << 3;
pub const MDIO_CTRL: usize = 0x1414;
pub const MDIO_SPRES_PRMBL: u32 = 1 << 22;
pub const MDIO_START: u32 = 1 << 23;
pub const MDIO_OP_READ: u32 = 1 << 21;
pub const MDIO_BUSY: u32 = 1 << 27;
pub const MDIO_REG_SHIFT: u32 = 16;
pub const LPI_CTRL: usize = 0x1440;
pub const LPI_EN: u32 = 1;
pub const SERDES: usize = 0x1424;
pub const SERDES_MAC_CLK_SLOWDOWN: u32 = 1 << 17;
pub const SERDES_PHY_CLK_SLOWDOWN: u32 = 1 << 18;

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
pub const MAC_SPEED_SHIFT: u32 = 20;
pub const MAC_MC_ALL: u32 = 1 << 25;
pub const MAC_BC_EN: u32 = 1 << 26;
pub const MAC_SINGLE_PAUSE: u32 = 1 << 28;
pub const MAC_HASH_CRC32: u32 = 1 << 29;
pub const MAC_SPEED_SW: u32 = 1 << 30;
pub const MAC_STA_ADDR: usize = 0x1488;
pub const RX_HASH_TABLE: usize = 0x1490;
pub const MTU: usize = 0x149c;
pub const WOL_CTRL: usize = 0x14a0;
pub const WOL_MAGIC_EN: u32 = 1 << 2;
pub const WOL_MAGIC_PME: u32 = 1 << 3;
pub const WOL_LINK_EN: u32 = 1 << 4;
pub const WOL_LINK_PME: u32 = 1 << 5;

pub const SRAM_RFD0_INFO: usize = 0x1500;
pub const SRAM_TRD_ADDR: usize = 0x1518;
pub const SRAM_RXF_ADDR: usize = 0x1520;
pub const SRAM_RXF_LEN: usize = 0x1524;
pub const SRAM_TXF_ADDR: usize = 0x1528;
pub const SRAM_TXF_LEN: usize = 0x152c;
pub const LOAD_PTR: usize = 0x1534;
pub const RX_BASE_HI: usize = 0x1540;
pub const TX_BASE_HI: usize = 0x1544;
pub const RFD0_ADDR_LO: usize = 0x1550;
pub const RFD_RING_SIZE: usize = 0x1560;
pub const RX_BUF_SIZE: usize = 0x1564;
pub const RRD0_ADDR_LO: usize = 0x1568;
pub const RRD_RING_SIZE: usize = 0x1578;
pub const TPD_PRI1_ADDR_LO: usize = 0x157c;
pub const TPD_PRI0_ADDR_LO: usize = 0x1580;
pub const TPD_RING_SIZE: usize = 0x1584;
pub const TXQ_CTRL: usize = 0x1590;
pub const TXQ_EN: u32 = 1 << 5;
/// Ráfaga de 5 TPD, modo mejorado, 802.3 en LSO y opciones de IP.
pub const TXQ_BASE: u32 = 5 | 1 << 6 | 1 << 7 | 1 << 4;
pub const TX_TSO_THRESH: usize = 0x1594;
pub const TXF_WATER_MARK: usize = 0x1598;
pub const RXQ_CTRL: usize = 0x15a0;
pub const RXQ_EN: u32 = 1 << 31;
pub const RXQ_IPV6_CSUM: u32 = 1 << 7;
pub const RXQ_RFD_BURST_SHIFT: u32 = 20;
pub const RXD_DMA_CTRL: usize = 0x15ac;
pub const DMA_CTRL: usize = 0x15c0;
/// Lectura fuera de orden, datos antes que descriptores, retardos 4 y 15.
pub const DMA_BASE: u32 = 4 | 1 << 10 | 4 << 16 | 15 << 11;
pub const DMA_RREQ_BLEN_SHIFT: u32 = 4;
pub const SMB_STAT_TIMER: usize = 0x15c4;
pub const MB_RFD0_PIDX: usize = 0x15e0;
pub const TPD_PRI0_PIDX: usize = 0x15f2;
pub const TPD_PRI0_CIDX: usize = 0x15f6;

pub const ISR: usize = 0x1600;
pub const IMR: usize = 0x1604;
pub const INT_MANUAL: u32 = 1 << 2;
pub const INT_RXF_OV: u32 = 1 << 3;
pub const INT_RFD0_UR: u32 = 1 << 4;
pub const INT_TXF_UR: u32 = 1 << 8;
pub const INT_DMAR_TO: u32 = 1 << 9;
pub const INT_DMAW_TO: u32 = 1 << 10;
pub const INT_GPHY: u32 = 1 << 12;
pub const INT_GPHY_LPW: u32 = 1 << 13;
pub const INT_TXQ_TO: u32 = 1 << 14;
pub const INT_TX_PKT0: u32 = 1 << 15;
pub const INT_RX_PKT0: u32 = 1 << 16;
pub const INT_PHY_LINKDOWN: u32 = 1 << 26;
pub const INT_DIS: u32 = 1 << 31;
pub const INT_ERRORES: u32 = INT_DMAR_TO | INT_DMAW_TO | INT_TXQ_TO | INT_PHY_LINKDOWN;
pub const INT_MASCARA: u32 = INT_MANUAL | INT_RXF_OV | INT_RFD0_UR | INT_TXF_UR | INT_ERRORES | INT_GPHY | INT_GPHY_LPW | INT_TX_PKT0 | INT_RX_PKT0;
pub const INT_RETRIG: usize = 0x1608;
pub const RX_STATS: usize = 0x1700;
pub const RX_STATS_N: usize = 24;
pub const TX_STATS: usize = 0x1760;
pub const TX_STATS_N: usize = 25;
pub const CLK_GATING: usize = 0x1814;
/// Las seis compuertas; el AR8152 v1.1 sin la del receptor.
pub const CLK_GATING_TODO: u32 = 0x3f;
pub const CLK_GATING_RXMAC: u32 = 0x20;

// PHY.
pub const PHY_IER: u8 = 0x12;
pub const PHY_ISR: u8 = 0x13;
pub const PHY_ENLACE_INT: u16 = 0x0c00;
pub const PHY_PSSR: u8 = 0x11;
pub const PSSR_RESUELTO: u16 = 0x0800;
pub const PSSR_COMPLETO: u16 = 0x2000;

// Descriptor de envío, palabra 1.
pub const TPD_CCSUM_EN: u32 = 1 << 8;
pub const TPD_LSO_EN: u32 = 1 << 12;
pub const TPD_LSO_V2: u32 = 1 << 13;
pub const TPD_INS_VTAG: u32 = 1 << 15;
pub const TPD_IPV4: u32 = 1 << 16;
pub const TPD_ETH: u32 = 1 << 17;
pub const TPD_CCSUM_SHIFT: u32 = 18;
pub const TPD_MSS_SHIFT: u32 = 18;
pub const TPD_MSS_MASK: u32 = 0x1fff;
pub const TPD_EOP: u32 = 1 << 31;

// Descriptor de recepción devuelto, palabras 0 y 3.
pub const RRD_NUM_SHIFT: u32 = 16;
pub const RRD_IDX_SHIFT: u32 = 20;
pub const RRD_LARGO: u32 = 0x3fff;
pub const RRD_VLAN: u32 = 1 << 16;
pub const RRD_ERR_SUMA: u32 = 1 << 20;
pub const RRD_ERR_LARGO: u32 = 1 << 30;
pub const RRD_VALIDO: u32 = 1 << 31;
