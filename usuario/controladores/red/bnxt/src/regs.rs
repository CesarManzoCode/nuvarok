//! Números de la interfaz HWRM y del camino de datos (hoja I-079).

// Canal de peticiones en el BAR 0.
pub const CANAL: usize = 0x0;
pub const CANAL_AVISO: usize = 0x100;
pub const CANAL_LARGO: usize = 128;
pub const FIRMA_CORTA: u16 = 0x4321;

pub const VER_GET: u16 = 0x0;
pub const FUNC_VF_CFG: u16 = 0xf;
pub const FUNC_RESET: u16 = 0x11;
pub const FUNC_QCAPS: u16 = 0x15;
pub const FUNC_QCFG: u16 = 0x16;
pub const FUNC_CFG: u16 = 0x17;
pub const FUNC_DRV_UNRGTR: u16 = 0x1a;
pub const FUNC_DRV_RGTR: u16 = 0x1d;
pub const PORT_PHY_CFG: u16 = 0x20;
pub const PORT_PHY_QCFG: u16 = 0x27;
pub const QUEUE_QPORTCFG: u16 = 0x30;
pub const VNIC_ALLOC: u16 = 0x40;
pub const VNIC_FREE: u16 = 0x41;
pub const VNIC_CFG: u16 = 0x42;
pub const VNIC_RSS_CFG: u16 = 0x46;
pub const VNIC_PLCMODES_CFG: u16 = 0x48;
pub const RING_ALLOC: u16 = 0x50;
pub const RING_FREE: u16 = 0x51;
pub const RING_GRP_ALLOC: u16 = 0x60;
pub const RING_GRP_FREE: u16 = 0x61;
pub const RSS_CTX_ALLOC: u16 = 0x70;
pub const RSS_CTX_FREE: u16 = 0x71;
pub const L2_FILTER_ALLOC: u16 = 0x90;
pub const L2_FILTER_FREE: u16 = 0x91;
pub const L2_SET_RX_MASK: u16 = 0x93;
pub const STAT_CTX_ALLOC: u16 = 0xb0;
pub const STAT_CTX_FREE: u16 = 0xb1;
pub const WOL_FILTER_ALLOC: u16 = 0xf0;
pub const WOL_FILTER_FREE: u16 = 0xf1;
pub const BACKING_QCAPS: u16 = 0x192;
pub const BACKING_CFG: u16 = 0x193;
pub const BACKING_CFG_V2: u16 = 0x1a3;
pub const BACKING_QCAPS_V2: u16 = 0x1a8;

// Tipos de anillo.
pub const ANILLO_CQ: u8 = 0;
pub const ANILLO_TX: u8 = 1;
pub const ANILLO_RX: u8 = 2;
pub const ANILLO_NQ: u8 = 5;
pub const INT_MSIX: u8 = 2;
pub const ANILLO_CON_NQ: u32 = 0x80;
pub const ANILLO_CON_BUFER: u32 = 0x100;

// Completados.
pub const CMP_TX: u32 = 0;
pub const CMP_TX_JUNTO: u32 = 2;
pub const CMP_RX: u32 = 17;
pub const CMP_RX_V3: u32 = 23;
pub const CMP_AVISO: u32 = 0x2e;
pub const NQ_CQ: u32 = 0x30;

// Avisos del firmware.
pub const EV_ENLACE: u16 = 0;
pub const EV_VELOCIDAD: u16 = 2;
pub const EV_VELOCIDAD_CFG: u16 = 6;
pub const EV_PHY_CFG: u16 = 7;
pub const EV_REINICIO: u16 = 8;

// Timbres de la fase 4.
pub const DB4_TX: u32 = 0;
pub const DB4_RX: u32 = 1 << 28;
pub const DB4_CP: u32 = 2 << 28;
pub const DB4_INDICE: u32 = 1 << 26;
pub const DB4_SIN_AVISO: u32 = 1 << 27;
pub const DB4_PASO: usize = 0x80;

// Timbres de las fases 5 y 7.
pub const DB_L2: u64 = 1 << 56;
pub const DB_VALIDO: u64 = 1 << 58;
pub const DB_SQ: u64 = 0;
pub const DB_SRQ: u64 = 2 << 60;
pub const DB_CQ_ARMAR: u64 = 6 << 60;
pub const DB_NQ_ARMAR: u64 = 0xb << 60;
pub const DB_PF_P5: usize = 0x10000;
pub const DB_VF_P5: usize = 0x4000;

// Descriptores de envío.
pub const TX_LARGO: u32 = 0x10;
pub const TX_FIN: u32 = 1 << 6;
pub const TX_SUMA_L4: u32 = 1;
pub const TX_SUMA_IP: u32 = 2;
pub const TX_LSO: u32 = 1 << 5;
pub const TX_T_IPID: u32 = 1 << 7;
pub const TX_META_VLAN: u32 = 1 << 28;
pub const TX_META_8021Q: u32 = 1 << 16;
pub const RX_BUFER: u32 = 4;
