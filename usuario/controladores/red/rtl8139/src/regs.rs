//! Registros del 8139 (los dos modos comparten casi todos).

pub const IDR0: usize = 0x00;
pub const MAR0: usize = 0x08;
pub const TX_ESTADO: usize = 0x10;
pub const TX_DIR: usize = 0x20;
pub const RX_BUF: usize = 0x30;
pub const CHIP_CMD: usize = 0x37;
pub const CAPR: usize = 0x38;
pub const INTR_MASK: usize = 0x3c;
pub const INTR_STATUS: usize = 0x3e;
pub const TX_CONFIG: usize = 0x40;
pub const RX_CONFIG: usize = 0x44;
pub const RX_PERDIDAS: usize = 0x4c;
pub const CFG9346: usize = 0x50;
pub const CONFIG1: usize = 0x52;
pub const MEDIA_STATUS: usize = 0x58;
pub const CONFIG3: usize = 0x59;
pub const CONFIG4: usize = 0x5a;
pub const HLT_CLK: usize = 0x5b;
pub const MULTI_INTR: usize = 0x5c;
pub const BMCR: usize = 0x62;
pub const BMSR: usize = 0x64;
pub const ANAR: usize = 0x66;
pub const ANLPAR: usize = 0x68;
pub const CONFIG5: usize = 0xd8;

// Solo del modo C+.
pub const CP_CONTADORES: usize = 0x10;
pub const CP_TX_DIR: usize = 0x20;
pub const CP_TX_ALTA: usize = 0x28;
pub const CP_TX_POLL: usize = 0xd9;
pub const CP_CMD: usize = 0xe0;
pub const CP_RX_DIR: usize = 0xe4;
pub const CP_UMBRAL_TX: usize = 0xec;

pub const CMD_REINICIO: u8 = 0x10;
pub const CMD_RX: u8 = 0x08;
pub const CMD_TX: u8 = 0x04;
pub const CMD_VACIO: u8 = 0x01;

/// Modo viejo: umbral y ráfaga sin límite, anillo de 32 KiB y `WRAP`.
pub const RX_BASE: u32 = 7 << 13 | 7 << 8 | 1 << 12 | 0x80;
