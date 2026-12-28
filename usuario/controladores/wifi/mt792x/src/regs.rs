//! Los registros de la familia MT792x (direcciones del chip).

// --- Identidad ----------------------------------------------------------------
pub const HW_CHIPID: u32 = 0x7001_0200;
pub const HW_REV: u32 = 0x7001_0204;
/// Con el bit 7 en un 7961, es un 7920.
pub const HW_BOUND: u32 = 0x7001_0020;

// --- Propiedad y estado del firmware ------------------------------------------
pub const CONN_ON_LPCTL: u32 = 0x7c06_0010;
pub const LPCTL_SET_OWN: u32 = 1 << 0;
pub const LPCTL_CLR_OWN: u32 = 1 << 1;
pub const LPCTL_OWN_SYNC: u32 = 1 << 2;
pub const CONN_ON_MISC: u32 = 0x7c06_00f0;
pub const MISC_FW_PWR_ON: u32 = 1 << 0;
pub const MISC_FW_N9_RDY: u32 = 0x3;
/// Reinicio del subsistema Wi-Fi (PCIe).
pub const WFSYS_SW_RST_B: u32 = 0x1800_0140;
/// El del MT7925.
pub const WFSYS_SW_RST_B_7925: u32 = 0x7c00_0140;
pub const WFSYS_RST_B: u32 = 1 << 0;
pub const WFSYS_INIT_DONE: u32 = 1 << 4;
pub const SWDEF_MODE: u32 = 0x0041_f23c;

// --- PCIe ---------------------------------------------------------------------
pub const PCIE_MAC_INT_ENABLE: u32 = 0x1_0188;
/// La ventana móvil: en sus bits 15:0 va la mitad alta de la dirección.
pub const REMAP_L1: u32 = 0xf_e24c;
pub const REMAP_L1_BASE: usize = 0x4_0000;

// --- WFDMA (PCIe) -------------------------------------------------------------
pub const WFDMA0: u32 = 0xd_4000;
pub const RST: u32 = WFDMA0 + 0x100;
pub const RST_LOGICA: u32 = 1 << 4;
pub const RST_DMASHDL: u32 = 1 << 5;
pub const INT_STA: u32 = WFDMA0 + 0x200;
pub const INT_ENA: u32 = WFDMA0 + 0x204;
pub const GLO_CFG: u32 = WFDMA0 + 0x208;
pub const RST_DTX_PTR: u32 = WFDMA0 + 0x20c;
pub const PRI_DLY_INT_CFG0: u32 = WFDMA0 + 0x2f0;
pub const GLO_CFG_EXT0: u32 = WFDMA0 + 0x2b0;
pub const EXT0_TX_DMASHDL_EN: u32 = 1 << 6;
pub const TX_RING: u32 = WFDMA0 + 0x300;
pub const RX_RING: u32 = WFDMA0 + 0x500;
pub const TX_EXT_CTRL: u32 = WFDMA0 + 0x600;
pub const RX_EXT_CTRL: u32 = WFDMA0 + 0x680;
pub const MCU_CMD: u32 = 0xd_41f0;
pub const MCU2HOST_SW_INT_ENA: u32 = 0xd_41f4;
pub const MCU_CMD_WAKE_RX: u32 = 1 << 0;

pub const GLO_TX_DMA_EN: u32 = 1 << 0;
pub const GLO_TX_DMA_BUSY: u32 = 1 << 1;
pub const GLO_RX_DMA_EN: u32 = 1 << 2;
pub const GLO_RX_DMA_BUSY: u32 = 1 << 3;
pub const GLO_DMA_SIZE_3: u32 = 3 << 4;
pub const GLO_TX_WB_DDONE: u32 = 1 << 6;
pub const GLO_FW_DWLD_BYPASS_DMASHDL: u32 = 1 << 9;
pub const GLO_FIFO_DIS_CHECK: u32 = 1 << 11;
pub const GLO_LITTLE_ENDIAN: u32 = 1 << 12;
pub const GLO_RX_WB_DDONE: u32 = 1 << 13;
pub const GLO_BASE_PTR_CHAIN_EN: u32 = 1 << 15;
pub const GLO_OMIT_RX_INFO_PFET2: u32 = 1 << 21;
pub const GLO_OMIT_RX_INFO: u32 = 1 << 27;
pub const GLO_OMIT_TX_INFO: u32 = 1 << 28;
pub const GLO_CLK_GAT_DIS: u32 = 1 << 30;

/// Causas de interrupción.
pub const INT_RX_MCU: u32 = 1 << 0;
pub const INT_RX_DATOS: u32 = 1 << 2;
pub const INT_RX_MCU_2: u32 = 1 << 22;
pub const INT_TX_DATOS: u32 = 1 << 4;
pub const INT_TX_DESCARGA: u32 = 1 << 26;
pub const INT_TX_MCU: u32 = 1 << 27;
pub const INT_MCU: u32 = 1 << 29;
pub const INT_TODAS: u32 = INT_RX_MCU | INT_RX_DATOS | INT_RX_MCU_2 | INT_TX_DATOS | INT_TX_DESCARGA | INT_TX_MCU | INT_MCU;

pub const DUMMY_CR: u32 = 0x5400_0120;
pub const NEED_REINIT: u32 = 1 << 1;
pub const DMASHDL_SW_CONTROL: u32 = 0x7c02_6004;
pub const DMASHDL_BYPASS: u32 = 1 << 28;

// --- WFDMA y UDMA (USB) -------------------------------------------------------
pub const UW_GLO_CFG: u32 = 0x7c02_4208;
pub const UW_TX_EXT_CTRL: u32 = 0x7c02_4600;
pub const DMASHDL_PAGE: u32 = 0x7c02_600c;
pub const DMASHDL_GROUP_SEQ_ORDER: u32 = 1 << 16;
pub const DMASHDL_REFILL: u32 = 0x7c02_6010;
pub const DMASHDL_PKT_MAX_SIZE: u32 = 0x7c02_601c;
pub const DMASHDL_GROUP_QUOTA: u32 = 0x7c02_6020;
pub const DMASHDL_Q_MAP: u32 = 0x7c02_6060;
pub const DMASHDL_SCHED_SET: u32 = 0x7c02_6070;
pub const WFDMA_HOST_CONFIG: u32 = 0x7c02_7030;
pub const USB_RXEVT_EP4_EN: u32 = 1 << 6;
pub const UDMA_TX_QSEL: u32 = 0x7400_0008;
pub const UDMA_FW_DL_EN: u32 = 1 << 3;
pub const UDMA_WLCFG_1: u32 = 0x7400_000c;
pub const WL_RX_AGG_PKT_LMT: u32 = 0xff;
pub const WL_TX_TMOUT_LMT: u32 = 0x0fff_ff00;
/// El plazo de envío que se le pone.
pub const TX_TMOUT: u32 = 50_000;
pub const UDMA_WLCFG_0: u32 = 0x7400_0018;
pub const WL_RX_AGG_TO_LMT: u32 = 0xffff;
pub const WL_TX_TMOUT_FUNC_EN: u32 = 1 << 16;
pub const WL_RX_MPSZ_PAD0: u32 = 1 << 18;
pub const WL_RX_FLUSH: u32 = 1 << 19;
pub const WL_TICK_1US_EN: u32 = 1 << 20;
pub const WL_RX_EN: u32 = 1 << 22;
pub const WL_TX_EN: u32 = 1 << 23;
pub const WL_RX_BUSY: u32 = 1 << 30;
pub const WL_TX_BUSY: u32 = 1 << 31;

/// Los que se tocan por los pedidos «UHW».
pub const CBTOP_WF_SUBSYS_RST: u32 = 0x7000_2600;
pub const CBTOP_WF_WHOLE_PATH: u32 = 1 << 0;
pub const UDMA_CONN_INFRA_STATUS: u32 = 0x7400_0a20;
pub const CONN_WFSYS_INIT_DONE: u32 = 1 << 22;
pub const UDMA_CONN_INFRA_STATUS_SEL: u32 = 0x7400_0a24;
pub const EPCTL_RST_OPT: u32 = 0x7401_1890;
pub const EPCTL_RST_OPT_BITS: u32 = 0x3f << 4 | 0x7 << 20;

// --- MAC ----------------------------------------------------------------------
pub const MDP_DCR0: u32 = 0x820c_d000;
pub const MDP_DCR0_DAMSDU_EN: u32 = 1 << 15;
pub const MDP_DCR0_RX_HDR_TRANS_EN: u32 = 1 << 19;
pub const MDP_DCR1: u32 = 0x820c_d004;
pub const MAX_RX_LEN: u32 = 0xfff8;
pub const WTBL_UPDATE: u32 = 0x820d_4230;
pub const WTBL_ADM_COUNT_CLEAR: u32 = 1 << 12;
pub const WTBL_BUSY: u32 = 1 << 31;
/// Banda 0.
pub const TMAC_CTCR0: u32 = 0x820e_40f4;
pub const CTCR0_REFTIME: u32 = 0x3f;
pub const CTCR0_DDLMT_EN: u32 = 1 << 17;
pub const CTCR0_DDLMT_VHT_SMPDU_EN: u32 = 1 << 18;
pub const RMAC_MIB_AIRTIME0: u32 = 0x820e_5380;
pub const RMAC_MIB_TIME0: u32 = 0x820e_53c4;
pub const MIB_RXTIME_EN: u32 = 1 << 30;
pub const MIB_SCR1: u32 = 0x820e_d004;
pub const MIB_DUR_EN: u32 = 1 << 8 | 1 << 9;
pub const DMA_DCR0: u32 = 0x820e_7000;
pub const DMA_DCR0_G5_EN: u32 = 1 << 23;
pub const WTBLOFF_RSCR: u32 = 0x820e_9008;
pub const RSCR_RCPI_MODE: u32 = 3 << 30;
pub const RSCR_RCPI_PARAM: u32 = 3 << 24;

// --- Lo propio del MT7925 -----------------------------------------------------

/// El estado de la carga del parche (se borra al reiniciar por SDIO).
pub const CONN_STATUS: u32 = 0x7c05_3c10;
pub const WIFI_PATCH_DL_STATE: u32 = 1 << 0;

pub const HW_EMI_CTL: u32 = 0x1801_1100;
pub const HW_EMI_SLPPROT_EN: u32 = 1 << 1;
pub const RST_DRX_PTR: u32 = 0xd_4280;
pub const INT_RX_PRI: u32 = 0xd_4298;
pub const INT_TX_PRI: u32 = 0xd_429c;
pub const UWFDMA0_GLO_CFG_EXT1: u32 = 0x7c02_42b4;
/// Las causas: eventos (anillo 0), datos (anillo 2), envíos de datos, órdenes
/// (anillo 15), firmware y avisos del MCU.
pub const INT_TODAS_7925: u32 = INT_RX_MCU | INT_RX_DATOS | INT_TX_DATOS | 1 << 25 | INT_TX_DESCARGA | INT_TX_MCU | INT_MCU;
pub const CBTOP_WF_SUBSYS_RST_7925: u32 = 0x7002_8600;
pub const WFSYS_HECHO_7925: u32 = 0x184c_1604;
pub const WFSYS_HECHO_7925_VALOR: u32 = 0x0000_1d1e;

// --- Lo propio del MT7927 -----------------------------------------------------

pub const GLO_CSR_LBK_RX_Q_SEL_EN: u32 = 1 << 20;
pub const GLO_ADDR_EXT_EN: u32 = 1 << 26;
/// La precarga de los anillos.
pub const PREFETCH_CTRL: u32 = 0xd_7030;
pub const PREFETCH_CFG0: u32 = 0xd_70f0;
/// El reinicio de la radio y lo que se mira alrededor (desplazamientos del BAR).
pub const CBINFRA_RGU_WF_RST: u32 = 0x1f_8600;
pub const CBINFRA_WF_SUBSYS: u32 = 1 << 4;
pub const CBINFRA_MCU_OWN_SET: u32 = 0x1f_5034;
pub const ROMCODE_INDEX: u32 = 0xc_1604;
pub const MCU_OCIOSO: u32 = 0x1d1e;
pub const PCIE2AP_REMAP_WF_0_54: u32 = 0x2_1008;
pub const SEMA_OWN_STA: u32 = 0x4_0000;
pub const SEMA_OWN_STA_REP: u32 = 0x4_0400;
/// Eventos en el anillo 6 y datos en el 4 y el 7.
pub const INT_TODAS_7927: u32 = 1 << 12 | 1 << 14 | 1 << 15 | INT_TX_DATOS | 1 << 25 | INT_TX_DESCARGA | INT_TX_MCU | INT_MCU;
