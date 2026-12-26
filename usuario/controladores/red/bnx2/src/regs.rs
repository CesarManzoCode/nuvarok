//! Registros de la familia NetXtreme II de 1 Gbit (BCM5706/5708/5709/5716),
//! cotejados contra la hoja I-079.
#![allow(dead_code)]

pub const PCI_GRC_WINDOW_ADDR: usize = 0x400;
pub const PCI_CONFIG_3: usize = 0x40c;
pub const PCI_SWAP_DIAG0: usize = 0x418;
pub const PCI_MSIX_CONTROL: usize = 0x4c0;
pub const PCI_MSIX_TBL_OFF_BIR: usize = 0x4c4;
pub const PCI_MSIX_PBA_OFF_BIT: usize = 0x4c8;
pub const PCI_GRC_WINDOW2_ADDR: usize = 0x614;
pub const PCI_GRC_WINDOW3_ADDR: usize = 0x618;

pub const MISC_CONFIG: usize = 0x68;
pub const MISC_CONFIG_WORD_SWAP: u32 = 1 << 3;
pub const MISC_CONFIG_WINDOW: u32 = 1 << 7;
pub const MISC_CONFIG_RST_REQ: u32 = 1 << 8;
pub const MISC_CONFIG_RST_BSY: u32 = 1 << 9;
pub const MISC_STATUS: usize = 0x6c;
pub const MISC_STATUS_PCIX: u32 = 1 << 3;
pub const REG_WINDOW_ADDRESS: usize = 0x78;
pub const REG_WINDOW: usize = 0x80;
pub const INT_ACK_CMD: usize = 0x84;
pub const INT_ACK_INDEX_VALID: u32 = 1 << 16;
pub const INT_ACK_USE_HC_PARAM: u32 = 1 << 17;
pub const INT_ACK_MASK: u32 = 1 << 18;
pub const STATUS_BIT_SET: usize = 0x88;
pub const STATUS_BIT_CLEAR: usize = 0x8c;
pub const DEVICE_CONTROL: usize = 0xb4;
pub const DEVICE_STATUS_PENDIENTE: u32 = 1 << 21;

pub const MISC_COMMAND: usize = 0x800;
pub const MISC_COMMAND_SW_RESET: u32 = 1 << 4;
pub const MISC_ID: usize = 0x808;
pub const ENABLE_SET: usize = 0x810;
pub const ENABLE_CLR: usize = 0x814;
pub const ENABLE_TX_HEADER_Q: u32 = 1 << 7;
pub const ENABLE_EMAC: u32 = 1 << 9;
pub const ENABLE_RX_PARSER_MAC: u32 = 1 << 10;
pub const ENABLE_TX_DMA: u32 = 1 << 4;
pub const ENABLE_RX_V2P: u32 = 1 << 15;
pub const ENABLE_RX_DMA: u32 = 1 << 17;
pub const ENABLE_HOST_COALESCE: u32 = 1 << 19;
pub const ENABLE_CONTEXT: u32 = 1 << 21;
pub const ENABLE_DMA_ENGINE: u32 = 1 << 26;
pub const ENABLE_DEFAULT: u32 = 0x17ff_ffff;
pub const GP_HW_CTL0: usize = 0x8bc;
pub const NEW_CORE_CTL: usize = 0x8c8;
pub const NEW_CORE_CTL_DMA: u32 = 1 << 16;
pub const ECO_HW_CTL: usize = 0x8cc;
pub const DUAL_MEDIA_CTRL: usize = 0x8ec;

pub const DMA_CONFIG: usize = 0xc08;
pub const TDMA_CONFIG: usize = 0x5c08;

pub const CTX_COMMAND: usize = 0x1000;
pub const CTX_VIRT_ADDR: usize = 0x1008;
pub const CTX_PAGE_TBL: usize = 0x100c;
pub const CTX_DATA_ADR: usize = 0x1010;
pub const CTX_DATA: usize = 0x1014;
pub const CTX_CTX_CTRL: usize = 0x101c;
pub const CTX_CTX_DATA: usize = 0x1020;
pub const CTX_HOST_PAGE_CTRL: usize = 0x10c8;
pub const CTX_HOST_PAGE_DATA0: usize = 0x10cc;
pub const CTX_HOST_PAGE_DATA1: usize = 0x10d0;
pub const ESCRIBIENDO: u32 = 1 << 30;

pub const EMAC_MODE: usize = 0x1400;
pub const EMAC_MODE_HALF: u32 = 1 << 1;
pub const EMAC_MODE_PORT: u32 = 3 << 2;
pub const EMAC_MODE_MII: u32 = 1 << 2;
pub const EMAC_MODE_GMII: u32 = 2 << 2;
pub const EMAC_MODE_MII_10M: u32 = 3 << 2;
pub const EMAC_MODE_MAC_LOOP: u32 = 1 << 4;
pub const EMAC_MODE_25G: u32 = 1 << 5;
pub const EMAC_MODE_FORCE_LINK: u32 = 1 << 11;
pub const EMAC_MODE_MPKT: u32 = 1 << 18;
pub const EMAC_MODE_MPKT_RCVD: u32 = 1 << 19;
pub const EMAC_MODE_ACPI_RCVD: u32 = 1 << 20;
pub const EMAC_STATUS: usize = 0x1404;
pub const EMAC_STATUS_LINK: u32 = 1 << 11;
pub const EMAC_STATUS_LINK_CHANGE: u32 = 1 << 12;
pub const EMAC_ATTENTION_ENA: usize = 0x1408;
pub const EMAC_ATTENTION_LINK: u32 = 1 << 11;
pub const EMAC_MAC_MATCH0: usize = 0x1410;
pub const EMAC_BACKOFF_SEED: usize = 0x1498;
pub const EMAC_RX_MTU_SIZE: usize = 0x149c;
pub const EMAC_RX_MTU_JUMBO: u32 = 1 << 31;
pub const EMAC_MDIO_COMM: usize = 0x14ac;
pub const MDIO_READ: u32 = 2 << 26;
pub const MDIO_WRITE: u32 = 1 << 26;
pub const MDIO_BUSY: u32 = 1 << 29;
pub const MDIO_DISEXT: u32 = 1 << 30;
pub const EMAC_TX_MODE: usize = 0x14bc;
pub const EMAC_TX_MODE_FLOW: u32 = 1 << 4;
pub const EMAC_TX_LENGTHS: usize = 0x14c4;
pub const EMAC_RX_MODE: usize = 0x14c8;
pub const RX_MODE_FLOW: u32 = 1 << 2;
pub const RX_MODE_PROMISCUO: u32 = 1 << 8;
pub const RX_MODE_SORT: u32 = 1 << 12;
pub const EMAC_MC_HASH0: usize = 0x14d0;

pub const RPM_CONFIG: usize = 0x1808;
pub const RPM_CONFIG_ACPI: u32 = 1 << 1;
pub const RPM_SORT_USER0: usize = 0x1820;
pub const SORT_BC: u32 = 1 << 16;
pub const SORT_MC: u32 = 1 << 17;
pub const SORT_MC_HASH: u32 = 1 << 18;
pub const SORT_PROMISCUO: u32 = 1 << 19;
pub const SORT_PROMISCUO_VLAN: u32 = 1 << 24;
pub const SORT_ENA: u32 = 1 << 31;

pub const RLUP_RSS_CONFIG: usize = 0x201c;
pub const RLUP_RSS_COMMAND: usize = 0x2048;
pub const RLUP_RSS_DATA: usize = 0x204c;
pub const RSS_COMMAND_WRITE_MASK: u32 = 0xff << 4;
pub const RSS_COMMAND_WRITE: u32 = 1 << 12;
pub const RSS_COMMAND_HASH_MASK: u32 = 7 << 14;
/// Todo el tráfico IPv4 e IPv6 (5709).
pub const RSS_CONFIG_IP: u32 = 1 | 1 << 2;

pub const RV2P_COMMAND: usize = 0x2800;
pub const RV2P_PROC1_RESET: u32 = 1 << 16;
pub const RV2P_PROC2_RESET: u32 = 1 << 17;
pub const RV2P_CONFIG: usize = 0x2808;
pub const RV2P_INSTR_HIGH: usize = 0x2830;
pub const RV2P_INSTR_LOW: usize = 0x2834;
pub const RV2P_PROC1_ADDR_CMD: usize = 0x2838;
pub const RV2P_PROC2_ADDR_CMD: usize = 0x283c;
pub const RV2P_RDWR: u32 = 1 << 31;

pub const MQ_CONFIG: usize = 0x3c08;
pub const MQ_CONFIG_HALT_DIS: u32 = 1 << 1;
pub const MQ_CONFIG_BIN_MODE: u32 = 1 << 2;
pub const MQ_CONFIG_BYP_BLK: u32 = 7 << 4;
pub const MQ_KNL_BYP_WIND_START: usize = 0x3c1c;
pub const MQ_KNL_WIND_END: usize = 0x3c20;
pub const MQ_MAP_L2_5: usize = 0x3d34;
pub const MQ_MAP_L2_5_ARM: u32 = 3 << 26;
pub const TSCH_TSS_CFG: usize = 0x4c1c;
pub const TBDR_CONFIG: usize = 0x5008;

pub const HC_COMMAND: usize = 0x6800;
pub const HC_COAL_NOW: u32 = 1 << 16;
pub const HC_STATS_NOW: u32 = 1 << 18;
pub const HC_CLR_STAT: u32 = 1 << 21;
pub const HC_CONFIG: usize = 0x6808;
pub const HC_CFG_COLLECT: u32 = 1;
pub const HC_CFG_RX_TMR: u32 = 1 << 1;
pub const HC_CFG_TX_TMR: u32 = 1 << 2;
pub const HC_CFG_ONE_SHOT: u32 = 1 << 17;
pub const HC_CFG_INT_PARAM: u32 = 1 << 18;
pub const HC_CFG_SB_128: u32 = 1 << 24;
pub const HC_ATTN_BITS_ENABLE: usize = 0x680c;
pub const HC_STATUS_ADDR_L: usize = 0x6810;
pub const HC_STATUS_ADDR_H: usize = 0x6814;
pub const HC_STATS_ADDR_L: usize = 0x6818;
pub const HC_STATS_ADDR_H: usize = 0x681c;
pub const HC_TX_TRIP: usize = 0x6820;
pub const HC_COMP_TRIP: usize = 0x6824;
pub const HC_RX_TRIP: usize = 0x6828;
pub const HC_RX_TICKS: usize = 0x682c;
pub const HC_TX_TICKS: usize = 0x6830;
pub const HC_COM_TICKS: usize = 0x6834;
pub const HC_CMD_TICKS: usize = 0x6838;
pub const HC_STAT_COLLECT_TICKS: usize = 0x6840;
pub const HC_STATS_TICKS: usize = 0x6844;
pub const HC_MSIX_BIT_VECTOR: usize = 0x6918;
/// El grupo de registros de cada vector a partir del segundo.
pub const HC_SB_CONFIG_1: usize = 0x6a00;
pub const HC_SB_PASO: usize = 0x24;
pub const HC_SB_TX_TRIP: usize = 0x4;
pub const HC_SB_RX_TRIP: usize = 0xc;
pub const HC_SB_RX_TICKS: usize = 0x10;
pub const HC_SB_TX_TICKS: usize = 0x14;

// Bits de atención del bloque de estado.
pub const ATTN_LINK: u32 = 1;
pub const ATTN_TIMER: u32 = 1 << 24;

// Direcciones internas, por la ventana indirecta.
pub const TXP_CPU: u32 = 0x0004_5000;
pub const TPAT_CPU: u32 = 0x0008_5000;
pub const RXP_CPU: u32 = 0x000c_5000;
pub const COM_CPU: u32 = 0x0010_5000;
pub const CP_CPU: u32 = 0x0018_5000;
pub const TXP_SCRATCH: u32 = 0x0006_0000;
pub const TPAT_SCRATCH: u32 = 0x000a_0000;
pub const RXP_SCRATCH: u32 = 0x000e_0000;
pub const COM_SCRATCH: u32 = 0x0012_0000;
pub const CP_SCRATCH: u32 = 0x001a_0000;
/// Desde la base de registros de cada procesador.
pub const CPU_MODE: u32 = 0;
pub const CPU_STATE: u32 = 0x4;
pub const CPU_PC: u32 = 0x1c;
pub const CPU_INSTRUCTION: u32 = 0x20;
pub const CPU_HALT: u32 = 1 << 10;
pub const RSS_TBL_SZ: u32 = 0x000e_0038;
pub const RBUF_CONFIG: u32 = 0x0020_000c;
pub const RBUF_CONFIG2: u32 = 0x0020_001c;
pub const RBUF_CONFIG3: u32 = 0x0020_0020;
pub const FW_RX_LOW_LATENCY: u32 = 0x0012_0058;
pub const FW_RX_DROP_COUNT: u32 = 0x0012_0084;
pub const MCP_TOE_ID: u32 = 0x0014_00a0;
pub const SHM_HDR_SIGNATURE: u32 = 0x0016_0000;
pub const SHMEM_FIJA: u32 = 0x0016_7c00;

// Memoria compartida con el firmware de arranque.
pub const DRV_RESET_SIGNATURE: u32 = 0x0;
pub const DRV_RESET_MAGIC: u32 = 0x4841_564b;
pub const DRV_MB: u32 = 0x4;
pub const FW_MB: u32 = 0x8;
pub const LINK_STATUS: u32 = 0xc;
pub const DRV_PULSE_MB: u32 = 0x10;
pub const DEV_INFO_SIGNATURE: u32 = 0x20;
pub const SHARED_HW_CFG: u32 = 0x3c;
pub const HW_CFG_PHY_2_5G: u32 = 0x20;
pub const HW_CFG_LINK_ON_VAUX: u32 = 0x8000;
pub const DEV_INFO_BC_REV: u32 = 0x4c;
pub const MAC_UPPER: u32 = 0x50;
pub const MAC_LOWER: u32 = 0x54;
pub const PORT_FEATURE: u32 = 0xd8;
pub const FEATURE_WOL: u32 = 0x0100_0000;
pub const FEATURE_ASF: u32 = 0x0400_0000;
pub const BC_STATE_CONDITION: u32 = 0x1c8;
pub const DRV_ACK_CAP_MB: u32 = 0x364;
pub const FW_CAP_MB: u32 = 0x368;

pub const MSG_RESET: u32 = 0x0100_0000;
pub const MSG_SUSPEND_WOL: u32 = 0x0400_0000;
pub const MSG_FW_TIMEOUT: u32 = 0x0500_0000;
pub const MSG_SUSPEND_NO_WOL: u32 = 0x0900_0000;
pub const MSG_UNLOAD_LNK_DN: u32 = 0x0b00_0000;
pub const MSG_CODE: u32 = 0xff00_0000;
pub const MSG_WAIT0: u32 = 0x0001_0000;
pub const MSG_WAIT1: u32 = 0x0002_0000;
pub const MSG_WAIT2: u32 = 0x0003_0000;
pub const MSG_WAIT3: u32 = 0x0004_0000;
pub const MSG_DATA: u32 = 0x00ff_0000;

// Contextos de conexión.
pub const CID_RX: u32 = 0;
pub const CID_RSS: u32 = 4;
pub const CID_TX: u32 = 16;
pub const L2CTX_TYPE: u32 = 0x0;
pub const L2CTX_TYPE_XI: u32 = 0x80;
pub const L2CTX_CMD_TYPE: u32 = 0x88;
pub const L2CTX_CMD_TYPE_XI: u32 = 0x240;
pub const L2CTX_TBDR_HI: u32 = 0xa0;
pub const L2CTX_TBDR_HI_XI: u32 = 0x258;
pub const L2CTX_TX_HOST_BIDX: usize = 0x88;
pub const L2CTX_TX_HOST_BSEQ: usize = 0x90;
pub const L2CTX_HOST_BDIDX: usize = 0x4;
pub const L2CTX_HOST_BSEQ: usize = 0x8;
pub const L2CTX_NX_BD_HI: u32 = 0x10;
pub const L2CTX_NX_BD_LO: u32 = 0x14;
pub const L2CTX_PG_BUF_SIZE: u32 = 0x48;

/// Ventana de registros que hay que proyectar: hasta los buzones.
pub const VENTANA: usize = 0x13000;
