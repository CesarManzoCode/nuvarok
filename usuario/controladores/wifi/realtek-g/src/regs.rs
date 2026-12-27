//! Registros del MAC de los rtl818x, como desplazamientos desde su base: en PCI
//! es el BAR de memoria y en USB la dirección 0xff00.

pub const MAC: u16 = 0x00;
pub const MAR: u16 = 0x08;
/// Anillo de envío de fondo (solo 8187SE) y de balizas.
pub const TBEDA: u16 = 0x14;
pub const TSFT: u16 = 0x18;
pub const TLPDA: u16 = 0x20;
pub const BRSR: u16 = 0x2c;
pub const BSSID: u16 = 0x2e;
pub const RESP_RATE: u16 = 0x34;
pub const EIFS: u16 = 0x35;
pub const CMD: u16 = 0x37;
pub const INT_MASK: u16 = 0x3c;
pub const INT_STATUS: u16 = 0x3e;
pub const TX_CONF: u16 = 0x40;
pub const RX_CONF: u16 = 0x44;
pub const INT_TIMEOUT: u16 = 0x48;
pub const TBDA: u16 = 0x4c;
pub const EEPROM_CMD: u16 = 0x50;
pub const CONFIG1: u16 = 0x52;
pub const CONFIG2: u16 = 0x53;
pub const ANAPARAM: u16 = 0x54;
pub const MSR: u16 = 0x58;
pub const CONFIG3: u16 = 0x59;
pub const CONFIG4: u16 = 0x5a;
pub const TESTR: u16 = 0x5b;
pub const PGSELECT: u16 = 0x5e;
pub const SECURITY: u16 = 0x5f;
pub const ANAPARAM2: u16 = 0x60;
pub const BEACON_INTERVAL: u16 = 0x70;
pub const ATIM_WND: u16 = 0x72;
pub const BEACON_INTERVAL_TIME: u16 = 0x74;
pub const ATIMTR_INTERVAL: u16 = 0x76;
pub const PHY_DELAY: u16 = 0x78;
pub const CARRIER_SENSE_COUNTER: u16 = 0x79;
pub const PHY: u16 = 0x7c;
pub const RF_PINS_OUTPUT: u16 = 0x80;
pub const RF_PINS_ENABLE: u16 = 0x82;
pub const RF_PINS_SELECT: u16 = 0x84;
pub const RF_PINS_INPUT: u16 = 0x86;
pub const RF_PARA: u16 = 0x88;
pub const RF_TIMING: u16 = 0x8c;
pub const GP_ENABLE: u16 = 0x90;
pub const GPIO0: u16 = 0x91;
pub const HSSI_PARA: u16 = 0x94;
pub const TX_AGC_CTL: u16 = 0x9c;
pub const TX_GAIN_CCK: u16 = 0x9d;
pub const TX_GAIN_OFDM: u16 = 0x9e;
pub const TX_ANTENNA: u16 = 0x9f;
pub const WPA_CONF: u16 = 0xb0;
pub const SIFS: u16 = 0xb4;
pub const DIFS: u16 = 0xb5;
pub const SLOT: u16 = 0xb6;
pub const CW_CONF: u16 = 0xbc;
pub const CW_VAL: u16 = 0xbd;
pub const RATE_FALLBACK: u16 = 0xbe;
pub const ACM_CONTROL: u16 = 0xbf;
pub const TX_DMA_POLLING: u16 = 0xd9;
pub const INT_MIG: u16 = 0xe2;
pub const RDSAR: u16 = 0xe4;
pub const TID_AC_MAP: u16 = 0xe8;
pub const ANAPARAM3A: u16 = 0xee;
pub const FEMR: u16 = 0xf4;
/// Cuenta de reintentos del 8187.
pub const REINTENTOS: u16 = 0xfa;
/// Parámetros de acceso del 8187B en el orden voz, video, normal, fondo.
pub const AC_8187B: [u16; 4] = [0xf0, 0xf4, 0xfc, 0xf8];

pub const CMD_ENVIAR: u8 = 1 << 2;
pub const CMD_RECIBIR: u8 = 1 << 3;
pub const CMD_REINICIAR: u8 = 1 << 4;

pub const EEPROM_LEE: u8 = 1 << 0;
pub const EEPROM_ESCRIBE: u8 = 1 << 1;
pub const EEPROM_RELOJ: u8 = 1 << 2;
pub const EEPROM_SELECCION: u8 = 1 << 3;
pub const EEPROM_NORMAL: u8 = 0 << 6;
pub const EEPROM_CARGAR: u8 = 1 << 6;
pub const EEPROM_PROGRAMAR: u8 = 2 << 6;
pub const EEPROM_CONFIGURAR: u8 = 3 << 6;

pub const CONFIG2_DIVERSIDAD: u8 = 1 << 6;
pub const CONFIG3_ANAPARAM: u8 = 1 << 6;
pub const CONFIG4_VCOOFF: u8 = 1 << 7;

pub const MSR_SIN_ENLACE: u8 = 0 << 2;
pub const MSR_INFRAESTRUCTURA: u8 = 2 << 2;
pub const MSR_EDCA: u8 = 4 << 2;

pub const TX_CONF_LAZO_MAC: u32 = 1 << 17;
pub const TX_CONF_LAZO_CONTINUO: u32 = 3 << 17;
pub const TX_CONF_SIN_ICV: u32 = 1 << 19;
pub const TX_CONF_DISCW: u32 = 1 << 20;
pub const TX_CONF_SAT_HWPLCP: u32 = 1 << 24;
pub const TX_CONF_VERSION: u32 = 7 << 25;
pub const TX_CONF_DISREQQSIZE: u32 = 1 << 28;
pub const TX_CONF_PROBE_DTS: u32 = 1 << 29;
pub const TX_CONF_NUMERA: u32 = 1 << 30;
pub const TX_CONF_CW_MIN: u32 = 1 << 31;

pub const RX_CONF_MONITOR: u32 = 1 << 0;
pub const RX_CONF_PROPIAS: u32 = 1 << 1;
pub const RX_CONF_GRUPO: u32 = 1 << 2;
pub const RX_CONF_DIFUSION: u32 = 1 << 3;
pub const RX_CONF_FCS: u32 = 1 << 5;
pub const RX_CONF_DATOS: u32 = 1 << 18;
pub const RX_CONF_CONTROL: u32 = 1 << 19;
pub const RX_CONF_GESTION: u32 = 1 << 20;
pub const RX_CONF_BSSID: u32 = 1 << 23;
pub const RX_CONF_AUTORESET_PHY: u32 = 1 << 28;
pub const RX_CONF_CSDM1: u32 = 1 << 29;
pub const RX_CONF_CSDM2: u32 = 1 << 30;
pub const RX_CONF_SOLO_ERP: u32 = 1 << 31;

pub const TX_AGC_POR_TRAMA: u8 = 1 << 0;
pub const TX_AGC_ANTENA_POR_TRAMA: u8 = 1 << 1;
pub const TX_AGC_ANTENA_DEVUELTA: u8 = 1 << 2;
pub const CW_POR_TRAMA: u8 = 1 << 0;
pub const CW_REINTENTOS_POR_TRAMA: u8 = 1 << 1;

/// Interrupciones de 8180 y 8185: recibido, sus errores y las dos colas.
pub const INT_PCI: u16 = 0x0c3f;

// Descriptores de envío.
pub const TXD_SIN_CIFRAR: u32 = 1 << 15;
pub const TXD_BIEN: u32 = 1 << 15;
pub const TXD_MAS_FRAGMENTOS: u32 = 1 << 17;
pub const TXD_CTS: u32 = 1 << 18;
pub const TXD_RTS: u32 = 1 << 23;
pub const TXD_ULTIMO: u32 = 1 << 28;
pub const TXD_PRIMERO: u32 = 1 << 29;
pub const TXD_DMA: u32 = 1 << 30;
pub const TXD_PROPIO: u32 = 1 << 31;

// Descriptores de recepción.
pub const RXD_ICV_MAL: u32 = 1 << 12;
pub const RXD_FCS_MAL: u32 = 1 << 13;
pub const RXD_ERROR: u32 = 1 << 15;
pub const RXD_PREAMBULO_CORTO: u32 = 1 << 25;
pub const RXD_DESBORDE: u32 = 1 << 26;
pub const RXD_DMA_FALLO: u32 = 1 << 27;
pub const RXD_FIN_DE_ANILLO: u32 = 1 << 30;
pub const RXD_PROPIO: u32 = 1 << 31;
