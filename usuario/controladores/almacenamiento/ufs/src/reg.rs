//! Registros de UFSHCI y sus bits.

pub const CAP: usize = 0x00;
pub const CAPMCQ: usize = 0x04;
pub const VER: usize = 0x08;
pub const AHIT: usize = 0x18;
pub const IS: usize = 0x20;
pub const IE: usize = 0x24;
pub const HCS: usize = 0x30;
pub const HCE: usize = 0x34;
pub const UECPA: usize = 0x38;
pub const UECDL: usize = 0x3c;
pub const UECN: usize = 0x40;
pub const UECT: usize = 0x44;
pub const UECDME: usize = 0x48;
pub const UTRIACR: usize = 0x4c;
pub const UTRLBA: usize = 0x50;
pub const UTRLBAU: usize = 0x54;
pub const UTRLDBR: usize = 0x58;
pub const UTRLCLR: usize = 0x5c;
pub const UTRLRSR: usize = 0x60;
pub const UTMRLBA: usize = 0x70;
pub const UTMRLBAU: usize = 0x74;
pub const UTMRLDBR: usize = 0x78;
pub const UTMRLRSR: usize = 0x80;
pub const UICCMD: usize = 0x90;
pub const UCMDARG1: usize = 0x94;
pub const UCMDARG2: usize = 0x98;
pub const UCMDARG3: usize = 0x9c;
pub const MEM_CFG: usize = 0x300;
pub const MCQ_CFG: usize = 0x380;
/// Tamaño de la zona de registros sin MCQ.
pub const LARGO: usize = 0xa0;

/// Registros propios de los anfitriones de Qualcomm.
pub mod qcom {
    /// Ciclos del reloj del anfitrión en un microsegundo.
    pub const CICLOS_US: usize = 0xc0;
    pub const CFG0: usize = 0xd8;
    pub const CFG1: usize = 0xdc;
    /// Versión: mayor en 31:28, menor en 27:16.
    pub const VERSION: usize = 0xe4;
    /// Cómo dejó el firmware el arranque del enlace (desde la 6.2).
    pub const ARRANQUE: usize = 0x284c;
    /// CFG0: elige el UniPro viejo de engranaje 4.
    pub const UNIPRO_G4: u32 = 1 << 5;
    /// CFG1: usa el UniPro propio.
    pub const UNIPRO: u32 = 1;
    /// Registros de operación de la cola 0, desde el principio de los registros:
    /// SQD, SQIS, CQD y CQIS.
    pub const COLAS: [u32; 4] = [0x2_1000, 0x2_1040, 0x2_1080, 0x2_10c0];
}

pub mod cap {
    pub const AHIBERN8: u32 = 1 << 23;
    pub const DIR64: u32 = 1 << 24;
    /// La lista de un solo timbre no existe.
    pub const SIN_LSDB: u32 = 1 << 29;
    pub const MCQ: u32 = 1 << 30;
}

pub mod is {
    pub const UIC_ERROR: u32 = 0x4;
    pub const MODO_ENERGIA: u32 = 0x10;
    pub const HIBERN8_SALIO: u32 = 0x20;
    pub const HIBERN8_ENTRO: u32 = 0x40;
    pub const ENLACE_PERDIDO: u32 = 0x80;
    pub const UIC_FIN: u32 = 0x400;
    pub const FATALES: u32 = 0x800 | 0x80 | 0x1000 | 0x10000 | 0x20000 | 0x40000;
}

pub mod hcs {
    pub const APARATO: u32 = 0x1;
    pub const UTRL_LISTA: u32 = 0x2;
    pub const UTMRL_LISTA: u32 = 0x4;
    pub const UIC_LISTO: u32 = 0x8;
}

pub mod dme {
    pub const GET: u32 = 0x01;
    pub const SET: u32 = 0x02;
    pub const PEER_GET: u32 = 0x03;
    pub const LINK_STARTUP: u32 = 0x16;
    pub const HIBER_ENTER: u32 = 0x17;
    pub const HIBER_EXIT: u32 = 0x18;
}

/// Atributos de UniPro.
pub mod pa {
    pub const LCC: u32 = 0x155e;
    pub const CARRILES_TX: u32 = 0x1560;
    pub const CARRILES_TX_CONECTADOS: u32 = 0x1561;
    pub const ENGRANAJE_TX: u32 = 0x1568;
    pub const TERMINACION_TX: u32 = 0x1569;
    pub const SERIE_HS: u32 = 0x156a;
    pub const MODO: u32 = 0x1571;
    pub const CARRILES_RX: u32 = 0x1580;
    pub const CARRILES_RX_CONECTADOS: u32 = 0x1581;
    pub const ENGRANAJE_RX: u32 = 0x1583;
    pub const TERMINACION_RX: u32 = 0x1584;
    pub const MAX_PWM: u32 = 0x1586;
    pub const MAX_HS: u32 = 0x1587;
    pub const DATOS_USUARIO: u32 = 0x15b0;
    pub const ADAPTACION: u32 = 0x15d4;
    pub const LOCAL_FC0: u32 = 0xd041;
    pub const LOCAL_TC0: u32 = 0xd042;
    pub const LOCAL_AFC0: u32 = 0xd043;
}

/// Modos de energía del enlace.
pub const RAPIDO: u32 = 1;
pub const LENTO: u32 = 2;
/// Serie B de alta velocidad.
pub const SERIE_B: u32 = 2;
