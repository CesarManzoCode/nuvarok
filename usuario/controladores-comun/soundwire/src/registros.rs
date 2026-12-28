//! Los registros de un periférico SoundWire (MIPI SoundWire 1.2, datos en la
//! forma en que los nombra la especificación).

#![allow(dead_code)]

/// Una dirección de 32 bits mayor que esta va paginada (`SCP_AddrPage1/2`).
pub const SIN_PAGINA: u32 = 0x8000;
/// El número de periférico de la difusión.
pub const DIFUSION: u8 = 15;

// --- Puerto de datos 0 y puertos N (cada uno ocupa 0x100) ---------------------------------------
pub const DPN_PASO: u32 = 0x100;
pub const DPN_INT: u32 = 0x00;
pub const DPN_INTMASK: u32 = 0x01;
pub const DPN_PORTCTRL: u32 = 0x02;
pub const DPN_BLOCKCTRL1: u32 = 0x03;
pub const DPN_PREPARESTATUS: u32 = 0x04;
pub const DPN_PREPARECTRL: u32 = 0x05;
/// Separación entre los registros de los dos bancos.
pub const BANCO: u32 = 0x10;
pub const DPN_CHANNELEN: u32 = 0x20;
pub const DPN_BLOCKCTRL2: u32 = 0x21;
pub const DPN_SAMPLECTRL1: u32 = 0x22;
pub const DPN_SAMPLECTRL2: u32 = 0x23;
pub const DPN_OFFSETCTRL1: u32 = 0x24;
pub const DPN_OFFSETCTRL2: u32 = 0x25;
pub const DPN_HCTRL: u32 = 0x26;
pub const DPN_BLOCKCTRL3: u32 = 0x27;
pub const DPN_LANECTRL: u32 = 0x28;

// --- SCP ----------------------------------------------------------------------------------------
pub const SCP_INT1: u32 = 0x40;
pub const SCP_INTMASK1: u32 = 0x41;
pub const SCP_INT1_PARIDAD: u8 = 1 << 0;
pub const SCP_INT1_CHOQUE: u8 = 1 << 1;
pub const SCP_INT1_IMPL_DEF: u8 = 1 << 2;
pub const SCP_INTSTAT2: u32 = 0x42;
pub const SCP_INTSTAT3: u32 = 0x43;
pub const SCP_CTRL: u32 = 0x44;
pub const SCP_CTRL_PARAR_YA: u8 = 1 << 1;
pub const SCP_STAT: u32 = 0x44;
pub const SCP_STAT_NO_PARADO: u8 = 1 << 0;
pub const SCP_SYSTEMCTRL: u32 = 0x45;
pub const SCP_SYSTEMCTRL_PREPARAR: u8 = 1 << 0;
pub const SCP_SYSTEMCTRL_MODO1: u8 = 1 << 2;
pub const SCP_SYSTEMCTRL_DESPERTAR: u8 = 1 << 3;
pub const SCP_DEVNUMBER: u32 = 0x46;
pub const SCP_ADDRPAGE1: u32 = 0x48;
pub const SCP_ADDRPAGE2: u32 = 0x49;
pub const SCP_DEVID_0: u32 = 0x50;
pub const SCP_SDCA_INT1: u32 = 0x58;
pub const SCP_SDCA_INTMASK1: u32 = 0x5c;
/// `SCP_FrameCtrl`: escribirlo por difusión en el banco inactivo lo activa.
pub const SCP_FRAMECTRL: u32 = 0x60;
