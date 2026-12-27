//! Registros y bits del NetXtreme/NetLink (guía de programador BCM57xx).

// Espacio de configuración PCI.
pub const PCI_ORDEN: u32 = 0x04;
pub const PCI_MISC_HOST_CTRL: u32 = 0x68;
pub const PCI_DMA_RW_CTRL: usize = 0x6c;
pub const PCI_PCISTATE: usize = 0x70;
pub const PCI_CLOCK_CTRL: usize = 0x74;
pub const PCI_REG_BASE: u32 = 0x78;
pub const PCI_MEM_WIN_BASE: u32 = 0x7c;
pub const PCI_REG_DATA: u32 = 0x80;
pub const PCI_MEM_WIN_DATA: u32 = 0x84;
pub const PCI_DUAL_MAC_CTRL: usize = 0xb8;
pub const PCI_PRODID: u32 = 0xbc;
pub const PCI_PRODID_GEN2: u32 = 0xf4;
pub const PCI_PRODID_GEN15: u32 = 0xfc;

pub const HOST_CLEAR_INT: u32 = 1 << 0;
pub const HOST_MASK_INT: u32 = 1 << 1;
pub const HOST_WORD_SWAP: u32 = 1 << 3;
pub const HOST_PCISTATE_RW: u32 = 1 << 4;
pub const HOST_INDIRECT: u32 = 1 << 7;
pub const HOST_TAGGED_STATUS: u32 = 1 << 9;

pub const PCISTATE_CONV_PCI: u32 = 0x04;
pub const PCISTATE_APE_ALLOW: u32 = 0x0007_0000;

// Buzones (64 bits; se usa la mitad baja, en +4).
pub const MBOX_INT: usize = 0x200;
pub const MBOX_STD_PROD: usize = 0x268;
pub const MBOX_JMB_PROD: usize = 0x270;
pub const MBOX_RET_CONS: usize = 0x280;
pub const MBOX_TX_PROD: usize = 0x300;
pub const MBOX_TX_NIC: usize = 0x380;
/// Los buzones del BCM5906 están en otra ventana.
pub const MBOX_5906: usize = 0x5600;

pub const MAC_MODE: usize = 0x400;
pub const MODE_HALF_DUPLEX: u32 = 1 << 1;
pub const MODE_PORT_MASK: u32 = 0xc;
pub const MODE_PORT_TBI: u32 = 0xc;
pub const MODE_PORT_GMII: u32 = 0x8;
pub const MODE_PORT_MII: u32 = 0x4;
pub const MODE_LINK_POLARITY: u32 = 1 << 10;
pub const MODE_RXSTAT_ENABLE: u32 = 1 << 11;
pub const MODE_RXSTAT_CLEAR: u32 = 1 << 12;
pub const MODE_TXSTAT_ENABLE: u32 = 1 << 14;
pub const MODE_TXSTAT_CLEAR: u32 = 1 << 15;
pub const MODE_SEND_CONFIGS: u32 = 1 << 17;
pub const MODE_MAGIC_PKT: u32 = 1 << 18;
pub const MODE_ACPI: u32 = 1 << 19;
pub const MODE_TDE: u32 = 1 << 21;
pub const MODE_RDE: u32 = 1 << 22;
pub const MODE_FHDE: u32 = 1 << 23;
pub const MODE_APE_RX: u32 = 1 << 27;
pub const MODE_APE_TX: u32 = 1 << 28;

pub const MAC_STATUS: usize = 0x404;
pub const STATUS_PCS_SYNCED: u32 = 1 << 0;
pub const STATUS_SIGNAL_DET: u32 = 1 << 1;
pub const STATUS_CFG_CHANGED: u32 = 1 << 3;
pub const STATUS_SYNC_CHANGED: u32 = 1 << 4;
pub const STATUS_LNKSTATE_CHANGED: u32 = 1 << 12;
pub const STATUS_MI_COMPLETION: u32 = 1 << 22;
pub const MAC_EVENT: usize = 0x408;
pub const EVENT_LNKSTATE: u32 = 1 << 12;
pub const MAC_ADDR_0_HIGH: usize = 0x410;
pub const MAC_LED_CTRL: usize = 0x40c;
pub const MAC_TX_BACKOFF_SEED: usize = 0x438;
pub const MAC_RX_MTU: usize = 0x43c;
pub const MAC_TX_AUTO_NEG: usize = 0x444;
pub const MAC_MI_COM: usize = 0x44c;
pub const MI_WRITE: u32 = 0x0400_0000;
pub const MI_READ: u32 = 0x0800_0000;
pub const MI_READ_FAILED: u32 = 0x1000_0000;
pub const MI_START: u32 = 0x2000_0000;
pub const MAC_MI_STAT: usize = 0x450;
pub const MAC_MI_MODE: usize = 0x454;
pub const MI_MODE_BASE: u32 = 0x000c_0000;
pub const MI_MODE_500KHZ: u32 = 0x8000;
pub const MAC_TX_MODE: usize = 0x45c;
pub const TX_MODE_ENABLE: u32 = 0x2;
pub const TX_MODE_FLOW_CTRL: u32 = 0x10;
pub const TX_MODE_MBUF_LOCKUP_FIX: u32 = 0x100;
pub const TX_MODE_JMB_CNT: u32 = 0x00c0_0000;
pub const MAC_TX_LENGTHS: usize = 0x464;
pub const MAC_RX_MODE: usize = 0x468;
pub const RX_MODE_RESET: u32 = 0x1;
pub const RX_MODE_ENABLE: u32 = 0x2;
pub const RX_MODE_FLOW_CTRL: u32 = 0x4;
pub const RX_MODE_PROMISC: u32 = 0x100;
pub const RX_MODE_KEEP_VLAN: u32 = 0x400;
/// Claves IPv4/IPv6 con y sin TCP, 7 bits de tabla y el propio RSS.
pub const RX_MODE_RSS: u32 = 0x00ff_0000;
pub const RX_MODE_IPV6_CSUM: u32 = 0x0100_0000;
pub const RX_MODE_IPV4_FRAG_FIX: u32 = 0x0200_0000;
pub const MAC_HASH_0: usize = 0x470;
pub const MAC_RCV_RULE_0: usize = 0x480;
pub const MAC_RCV_RULE_CFG: usize = 0x500;
pub const MAC_LOW_WMARK: usize = 0x504;
pub const MAC_SERDES_CFG: usize = 0x590;
pub const SG_DIG_CTRL: usize = 0x5b0;
pub const SG_DIG_STATUS: usize = 0x5b4;
pub const MAC_RSS_INDIR: usize = 0x630;
pub const MAC_RSS_KEY: usize = 0x670;
pub const MAC_TX_STATS: usize = 0x800;
pub const MAC_RX_STATS: usize = 0x880;

pub const SNDDATAI_MODE: usize = 0xc00;
pub const SNDDATAI_STATSCTRL: usize = 0xc08;
pub const SNDDATAI_STATSENAB: usize = 0xc0c;
pub const ISO_PKT_TX: usize = 0xc20;
pub const SNDDATAC_MODE: usize = 0x1000;
pub const SNDBDS_MODE: usize = 0x1400;
pub const SNDBDI_MODE: usize = 0x1800;
pub const SNDBDC_MODE: usize = 0x1c00;
pub const RCVLPC_MODE: usize = 0x2000;
pub const RCVLPC_CONFIG: usize = 0x2010;
pub const RCVLPC_STATSCTRL: usize = 0x2014;
pub const RCVLPC_STATS_ENABLE: usize = 0x2018;
pub const RCVDBDI_MODE: usize = 0x2400;
pub const RCVDBDI_JUMBO_BD: usize = 0x2440;
pub const RCVDBDI_STD_BD: usize = 0x2450;
pub const RCVDBDI_MINI_BD: usize = 0x2460;
pub const RCVDCC_MODE: usize = 0x2800;
pub const RCVBDI_MODE: usize = 0x2c00;
pub const RCVBDI_STD_THRESH: usize = 0x2c18;
pub const RCVBDI_JUMBO_THRESH: usize = 0x2c1c;
pub const STD_REPLENISH_LWM: usize = 0x2d00;
pub const JMB_REPLENISH_LWM: usize = 0x2d04;
pub const RCVCC_MODE: usize = 0x3000;
pub const RCVLSC_MODE: usize = 0x3400;

// Bloques de energía y reloj (CPMU).
pub const CPMU_CTRL: usize = 0x3600;
pub const CPMU_STATUS: usize = 0x362c;
pub const CPMU_CLOCK_ORIDE: usize = 0x3628;

pub const MBFREE_MODE: usize = 0x3800;
pub const HOSTCC_MODE: usize = 0x3c00;
pub const HOSTCC_ENABLE: u32 = 0x2;
pub const HOSTCC_NOW: u32 = 0x8;
pub const HOSTCC_CLRTICK: u32 = 0x600;
pub const HOSTCC_RXCOL_TICKS: usize = 0x3c08;
pub const HOSTCC_TXCOL_TICKS: usize = 0x3c0c;
pub const HOSTCC_RXMAX_FRAMES: usize = 0x3c10;
pub const HOSTCC_TXMAX_FRAMES: usize = 0x3c14;
pub const HOSTCC_RXCOL_TICK_INT: usize = 0x3c18;
pub const HOSTCC_TXCOL_TICK_INT: usize = 0x3c1c;
pub const HOSTCC_RXCOL_MAXF_INT: usize = 0x3c20;
pub const HOSTCC_TXCOL_MAXF_INT: usize = 0x3c24;
pub const HOSTCC_STAT_TICKS: usize = 0x3c28;
pub const HOSTCC_STATS_HOST: usize = 0x3c30;
pub const HOSTCC_STATUS_HOST: usize = 0x3c38;
pub const HOSTCC_STATS_NIC: usize = 0x3c40;
pub const HOSTCC_STATUS_NIC: usize = 0x3c44;
pub const HOSTCC_STATUS_RING1: usize = 0x3d00;
pub const HOSTCC_RXCOL_VEC1: usize = 0x3d80;

pub const MEMARB_MODE: usize = 0x4000;
pub const BUFMGR_MODE: usize = 0x4400;
pub const BUFMGR_MB_POOL_ADDR: usize = 0x4408;
pub const BUFMGR_MB_POOL_SIZE: usize = 0x440c;
pub const BUFMGR_MB_RDMA_LOW: usize = 0x4410;
pub const BUFMGR_MB_MACRX_LOW: usize = 0x4414;
pub const BUFMGR_MB_HIGH: usize = 0x4418;
pub const BUFMGR_DESC_POOL_ADDR: usize = 0x442c;
pub const BUFMGR_DESC_POOL_SIZE: usize = 0x4430;
pub const BUFMGR_DMA_LOW: usize = 0x4434;
pub const BUFMGR_DMA_HIGH: usize = 0x4438;

pub const RDMAC_MODE: usize = 0x4800;
pub const RDMA_RSRVCTRL_2: usize = 0x4890;
pub const LSO_CRPTEN_2: usize = 0x48a0;
pub const RDMA_RSRVCTRL: usize = 0x4900;
pub const LSO_CRPTEN: usize = 0x4910;
pub const RDMA_LENGTH: usize = 0x4be0;
pub const WDMAC_MODE: usize = 0x4c00;

pub const RX_CPU: usize = 0x5000;
pub const TX_CPU: usize = 0x5400;
pub const CPU_MODE: usize = 0x00;
pub const CPU_STATE: usize = 0x04;
pub const CPU_PC: usize = 0x1c;
pub const CPU_HALT: u32 = 0x400;
pub const RX_CPU_SCRATCH: u32 = 0x30000;
pub const TX_CPU_SCRATCH: u32 = 0x34000;
pub const CPU_SCRATCH_LARGO: u32 = 0x4000;
/// En el 5705 el programa de segmentación ocupa el principio de los búferes.
pub const SRAM_MBUF_5705: u32 = 0x10000;
pub const SRAM_MBUF_5705_LARGO: u32 = 0xe000;
pub const VCPU_STATUS: usize = 0x5100;
pub const VCPU_INIT_DONE: u32 = 0x0400_0000;
pub const VCPU_DRV_RESET: u32 = 0x0800_0000;

pub const FTQ_RESET: usize = 0x5c00;
pub const MSGINT_MODE: usize = 0x6000;
pub const DMAC_MODE: usize = 0x6400;

pub const GRC_MODE: usize = 0x6800;
/// Intercambio de bytes y palabras de los datos y de palabras de lo demás,
/// para un equipo de extremo menor.
pub const GRC_SWAP: u32 = 0x04 | 0x10 | 0x20;
pub const GRC_HOST_STACKUP: u32 = 1 << 16;
pub const GRC_HOST_SENDBDS: u32 = 1 << 17;
pub const GRC_NO_TX_PHDR: u32 = 1 << 20;
pub const GRC_IRQ_ON_MAC_ATTN: u32 = 1 << 26;
pub const GRC_IRQ_ON_FLOW_ATTN: u32 = 1 << 28;
pub const GRC_MISC_CFG: usize = 0x6804;
pub const MISC_CORECLK_RESET: u32 = 1 << 0;
pub const MISC_EPHY_IDDQ: u32 = 0x0020_0000;
pub const MISC_KEEP_GPHY_POWER: u32 = 0x0400_0000;
pub const MISC_BOARD_MASK: u32 = 0x0001_e000;
pub const GRC_LOCAL_CTRL: usize = 0x6808;
pub const GRC_EEPROM_ADDR: usize = 0x6838;
pub const GRC_EEPROM_DATA: usize = 0x683c;
pub const GRC_VCPU_EXT_CTRL: usize = 0x6890;
pub const VCPU_HALT_CPU: u32 = 0x0040_0000;
pub const GRC_FASTBOOT_PC: usize = 0x6894;

pub const NVRAM_CMD: usize = 0x7000;
pub const NVRAM_ADDR: usize = 0x700c;
pub const NVRAM_RDDATA: usize = 0x7010;
pub const NVRAM_SWARB: usize = 0x7020;
pub const NVRAM_ACCESS: usize = 0x7024;
pub const NVRAM_DONE: u32 = 0x08;
pub const NVRAM_GO: u32 = 0x10;
pub const NVRAM_FIRST_LAST: u32 = 0x180;
pub const SWARB_REQ1: u32 = 0x02;
pub const SWARB_CLR1: u32 = 0x20;
pub const SWARB_CLR0: u32 = 0x10;
pub const SWARB_GNT1: u32 = 0x200;

// Memoria interna del chip (se llega por la ventana de configuración).
pub const SRAM_SEND_RCB: u32 = 0x100;
pub const SRAM_RET_RCB: u32 = 0x200;
pub const SRAM_STATS: u32 = 0x300;
pub const SRAM_STATUS: u32 = 0xb00;
pub const SRAM_FW_MBOX: u32 = 0xb50;
/// «KevT»: el controlador la escribe antes de reiniciar y el firmware de
/// arranque la devuelve invertida al terminar.
pub const FIRMA_FW: u32 = 0x4b65_7654;
pub const SRAM_DATA_SIG: u32 = 0xb54;
pub const SRAM_DATA_CFG: u32 = 0xb58;
pub const CFG_PHY_FIBRA: u32 = 0x20;
pub const CFG_PHY_MASK: u32 = 0x30;
pub const CFG_ASF: u32 = 0x80;
pub const SRAM_FW_DRV_STATE: u32 = 0xc04;
pub const DRV_START: u32 = 1;
pub const DRV_UNLOAD: u32 = 2;
pub const DRV_SUSPEND: u32 = 4;
pub const SRAM_MAC_HIGH: u32 = 0xc14;
pub const SRAM_MAC_LOW: u32 = 0xc18;
pub const SRAM_WOL: u32 = 0xd30;
pub const WOL_MAGICO: u32 = 0x474c_0000 | 0x1 | 0x2 | 0x4;
pub const SRAM_TX_DESC: u32 = 0x4000;
pub const SRAM_RX_STD_DESC: u32 = 0x6000;
pub const SRAM_RX_JMB_DESC: u32 = 0x7000;

// APE (procesador de gestión; BAR 2).
pub const APE_EVENT: usize = 0x000c;
pub const APE_LOCK_REQ: usize = 0x002c;
pub const APE_LOCK_GRANT: usize = 0x004c;
pub const APE_SEG_SIG: usize = 0x4000;
pub const APE_SIG_MAGIC: u32 = 0x4150_4521;
pub const APE_FW_STATUS: usize = 0x400c;
pub const APE_FW_READY: u32 = 0x100;
pub const APE_HOST_SEG_SIG: usize = 0x4200;
pub const APE_HOST_SEG_LEN: usize = 0x4204;
pub const APE_HOST_INIT_COUNT: usize = 0x4208;
pub const APE_HOST_BEHAVIOR: usize = 0x4210;
pub const APE_HOST_HEARTBEAT_MS: usize = 0x4214;
pub const APE_HOST_HEARTBEAT: usize = 0x4218;
pub const APE_HOST_DRVR_STATE: usize = 0x421c;
pub const APE_EVENT_STATUS: usize = 0x4300;
pub const APE_PER_LOCK_REQ: usize = 0x8400;
pub const APE_PER_LOCK_GRANT: usize = 0x8420;
pub const APE_LOCK_DRIVER: u32 = 0x1000;
pub const APE_PENDIENTE: u32 = 0x8000_0000;
