//! Registros del MAC RT2800 (y de los chips anteriores que comparten su forma).

pub const WPDMA_GLO_CFG: u32 = 0x0208;
pub const WPDMA_TX_EN: u32 = 1;
pub const WPDMA_TX_BUSY: u32 = 1 << 1;
pub const WPDMA_RX_EN: u32 = 1 << 2;
pub const WPDMA_RX_BUSY: u32 = 1 << 3;
pub const WPDMA_TX_WRITEBACK_DONE: u32 = 1 << 6;
pub const WPDMA_RST_IDX: u32 = 0x020c;
pub const DELAY_INT_CFG: u32 = 0x0210;
pub const INT_SOURCE_CSR: u32 = 0x0200;
pub const INT_MASK_CSR: u32 = 0x0204;
pub const INT_RX_DONE: u32 = 1 << 2;
/// Fin de DMA de las cuatro colas de datos.
pub const INT_TX_DMA: u32 = 0x78;
pub const INT_TX_FIFO_STATUS: u32 = 1 << 13;
/// Base de los anillos de envío (16 bytes cada uno) y de recepción.
pub const TX_BASE_PTR0: u32 = 0x0230;
pub const RX_BASE_PTR: u32 = 0x0290;

pub const E2PROM_CSR: u32 = 0x0004;
pub const E2PROM_CLOCK: u32 = 1;
pub const E2PROM_CS: u32 = 1 << 1;
pub const E2PROM_DI: u32 = 1 << 2;
pub const E2PROM_DO: u32 = 1 << 3;
pub const E2PROM_TYPE: u32 = 0x30;
pub const CMB_CTRL: u32 = 0x0020;
pub const CMB_CTRL_XTAL_RDY: u32 = 1 << 22;
pub const CMB_CTRL_PLL_LD: u32 = 1 << 23;
pub const CMB_CTRL_LDO0_EN: u32 = 1 << 31;
pub const CMB_CTRL_LDO_BGSEL: u32 = 0x3000_0000;
pub const EFUSE_CTRL_3290: u32 = 0x0024;
/// DATA3 primero: en 0x28, 0x2c, 0x30 y 0x34.
pub const EFUSE_DATA_3290: u32 = 0x0028;
pub const OSC_CTRL: u32 = 0x0038;
pub const COEX_CFG0: u32 = 0x0040;
pub const COEX_CFG2: u32 = 0x0048;
pub const PLL_CTRL: u32 = 0x0050;
pub const WLAN_FUN_CTRL: u32 = 0x0080;
pub const WLAN_EN: u32 = 1;
pub const WLAN_CLK_EN: u32 = 1 << 1;
pub const WLAN_RESET: u32 = 1 << 3;
pub const PCIE_APP0_CLK_REQ: u32 = 1 << 4;
pub const FRC_WL_ANT_SET: u32 = 1 << 5;
pub const AUX_CTRL: u32 = 0x010c;
pub const AUX_CTRL_WAKE_PCIE_EN: u32 = 1 << 1;
pub const AUX_CTRL_FORCE_PCIE_CLK: u32 = 1 << 10;
pub const OPT_14_CSR: u32 = 0x0114;
pub const GPIO_CTRL: u32 = 0x0228;
pub const USB_DMA_CFG: u32 = 0x02a0;
pub const US_CYC_CNT: u32 = 0x02a4;

pub const PBF_SYS_CTRL: u32 = 0x0400;
pub const PBF_SYS_CTRL_READY: u32 = 1 << 7;
pub const PBF_SYS_CTRL_HOST_RAM_WRITE: u32 = 1 << 16;
pub const HOST_CMD_CSR: u32 = 0x0404;
pub const PBF_CFG: u32 = 0x0408;
pub const PBF_MAX_PCNT: u32 = 0x040c;
pub const RF_CSR_CFG: u32 = 0x0500;
pub const RF_CSR_WRITE: u32 = 1 << 16;
pub const RF_CSR_BUSY: u32 = 1 << 17;
pub const EFUSE_CTRL: u32 = 0x0580;
pub const EFUSE_CTRL_ADDRESS: u32 = 0x03fe_0000;
pub const EFUSE_CTRL_MODE: u32 = 0xc0;
pub const EFUSE_CTRL_KICK: u32 = 1 << 30;
pub const EFUSE_CTRL_PRESENT: u32 = 1 << 31;
/// DATA0; DATA3 está en 0x59c y lleva las dos primeras palabras.
pub const EFUSE_DATA0: u32 = 0x0590;
pub const LDO_CFG0: u32 = 0x05d4;
pub const GPIO_SWITCH: u32 = 0x05dc;
pub const MAC_DEBUG_INDEX: u32 = 0x05e8;
pub const MAC_DEBUG_INDEX_XTAL: u32 = 1 << 31;

pub const MAC_CSR0: u32 = 0x1000;
pub const MAC_CSR0_3290: u32 = 0x0000;
pub const MAC_SYS_CTRL: u32 = 0x1004;
pub const MAC_SYS_RESET_CSR: u32 = 1;
pub const MAC_SYS_RESET_BBP: u32 = 1 << 1;
pub const MAC_SYS_ENABLE_TX: u32 = 1 << 2;
pub const MAC_SYS_ENABLE_RX: u32 = 1 << 3;
pub const MAC_ADDR_DW0: u32 = 0x1008;
pub const MAC_BSSID_DW0: u32 = 0x1010;
pub const MAX_LEN_CFG: u32 = 0x1018;
pub const BBP_CSR_CFG: u32 = 0x101c;
pub const BBP_CSR_READ: u32 = 1 << 16;
pub const BBP_CSR_BUSY: u32 = 1 << 17;
pub const BBP_CSR_RW_MODE: u32 = 1 << 19;
pub const RF_CSR_CFG0: u32 = 0x1020;
pub const RF_CSR_CFG0_BUSY: u32 = 1 << 31;
pub const LED_CFG: u32 = 0x102c;
pub const AMPDU_BA_WINSIZE: u32 = 0x1040;
pub const XIFS_TIME_CFG: u32 = 0x1100;
pub const BKOFF_SLOT_CFG: u32 = 0x1104;
pub const CH_TIME_CFG: u32 = 0x110c;
/// Autodespertar: adelanto (7:0), balizas que se salta (14:8) y activo (15).
pub const AUTOWAKEUP_CFG: u32 = 0x1208;
pub const BCN_TIME_CFG: u32 = 0x1114;
pub const TBTT_SYNC_CFG: u32 = 0x1118;
pub const INT_TIMER_CFG: u32 = 0x1128;
pub const CH_IDLE_STA: u32 = 0x1130;
pub const CH_BUSY_STA: u32 = 0x1134;
pub const CH_BUSY_STA_SEC: u32 = 0x1138;
pub const MAC_STATUS_CFG: u32 = 0x1200;
pub const MAC_STATUS_BBP_RF_BUSY: u32 = 3;
pub const PWR_PIN_CFG: u32 = 0x1204;
pub const AUTOWAKEUP_CFG: u32 = 0x1208;

pub const EDCA_AC0_CFG: u32 = 0x1300;
pub const TX_PWR_CFG_0: u32 = 0x1314;
pub const TX_PIN_CFG: u32 = 0x1328;
pub const TX_BAND_CFG: u32 = 0x132c;
pub const TX_SW_CFG0: u32 = 0x1330;
pub const TX_SW_CFG1: u32 = 0x1334;
pub const TX_SW_CFG2: u32 = 0x1338;
pub const TXOP_CTRL_CFG: u32 = 0x1340;
pub const TX_RTS_CFG: u32 = 0x1344;
pub const TX_TIMEOUT_CFG: u32 = 0x1348;
pub const TX_RTY_CFG: u32 = 0x134c;
pub const TX_LINK_CFG: u32 = 0x1350;
pub const HT_FBK_CFG0: u32 = 0x1354;
pub const HT_FBK_CFG1: u32 = 0x1358;
pub const LG_FBK_CFG0: u32 = 0x135c;
pub const LG_FBK_CFG1: u32 = 0x1360;
pub const CCK_PROT_CFG: u32 = 0x1364;
pub const OFDM_PROT_CFG: u32 = 0x1368;
pub const MM20_PROT_CFG: u32 = 0x136c;
pub const MM40_PROT_CFG: u32 = 0x1370;
pub const GF20_PROT_CFG: u32 = 0x1374;
pub const GF40_PROT_CFG: u32 = 0x1378;
pub const EXP_ACK_TIME: u32 = 0x1380;
pub const RX_FILTER_CFG: u32 = 0x1400;
/// Tira lo dañado, lo repetido, lo ajeno y las tramas de control.
pub const FILTRO_NORMAL: u32 = 0x1_bf97;
pub const AUTO_RSP_CFG: u32 = 0x1404;
pub const LEGACY_BASIC_RATE: u32 = 0x1408;
pub const HT_BASIC_RATE: u32 = 0x140c;
pub const TXOP_HLDR_ET: u32 = 0x1608;
pub const RX_STA_CNT0: u32 = 0x1700;
pub const TX_STA_CNT0: u32 = 0x170c;
pub const TX_STA_FIFO: u32 = 0x1718;

pub const WMM_AIFSN_CFG: u32 = 0x0214;
pub const WMM_CWMIN_CFG: u32 = 0x0218;
pub const WMM_CWMAX_CFG: u32 = 0x021c;
pub const WMM_TXOP0_CFG: u32 = 0x0220;
pub const BCN_OFFSET0: u32 = 0x042c;
pub const BCN_OFFSET1: u32 = 0x0430;

/// Donde se sube el firmware, según el bus.
pub const FIRMWARE_PCI: u32 = 0x2000;
pub const FIRMWARE_USB: u32 = 0x3000;
pub const HW_BEACON_BASE: [u32; 8] = [0x7800, 0x7a00, 0x7c00, 0x7e00, 0x7200, 0x7400, 0x5dc0, 0x5bc0];
pub const H2M_MAILBOX_CSR: u32 = 0x7010;
pub const H2M_MAILBOX_CID: u32 = 0x7014;
pub const H2M_MAILBOX_STATUS: u32 = 0x701c;
pub const H2M_INT_SRC: u32 = 0x7024;
pub const H2M_BBP_AGENT: u32 = 0x7028;

// Órdenes al MCU 8051.
pub const MCU_SLEEP: u8 = 0x30;
pub const MCU_WAKEUP: u8 = 0x31;
pub const MCU_CURRENT: u8 = 0x36;
pub const MCU_LED_AG_CONF: u8 = 0x52;
pub const MCU_LED_ACT_CONF: u8 = 0x53;
pub const MCU_LED_POLARITY: u8 = 0x54;
pub const MCU_BOOT_SIGNAL: u8 = 0x72;
pub const MCU_ANT_SELECT: u8 = 0x73;
pub const MCU_FREQ_OFFSET: u8 = 0x74;
pub const TOKEN_SLEEP: u8 = 1;
pub const TOKEN_RADIO_OFF: u8 = 2;
pub const TOKEN_WAKEUP: u8 = 3;
