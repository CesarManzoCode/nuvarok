//! Registros, bits y formato de las órdenes del lector Realtek por USB
//! (RTS5129, RTS5139, RTS5179). Fuentes en la investigación I-102.

// Puntos y pedidos del fabricante.
pub const PEDIDO_REGISTRO: u8 = 0x00;
/// En `wValue` (con los bytes cambiados), los dos bits altos dicen qué se hace.
pub const EP0_LEER: u16 = 2 << 14;
pub const EP0_ESCRIBIR: u16 = 3 << 14;

// Encabezado de las órdenes por el punto de salida: "RTCR", tipo, cuántas,
// etapas; después, 4 bytes por orden.
pub const MARCA: [u8; 4] = *b"RTCR";
pub const PAQUETE_LOTE: u8 = 0;
pub const PAQUETE_LECTURA_SEGUIDA: u8 = 1;
pub const PAQUETE_ESCRITURA_SEGUIDA: u8 = 2;
pub const ENCABEZADO: usize = 8;
pub const DATOS_DE_ESCRITURA_SEGUIDA: usize = 12;
/// Tamaño del búfer de órdenes.
pub const BYTES_DE_LOTE: usize = 1024;

pub const LEER_REGISTRO: u8 = 0;
pub const ESCRIBIR_REGISTRO: u8 = 1;
pub const COMPROBAR_REGISTRO: u8 = 2;

// Etapas tras la orden.
pub const ETAPA_RESPUESTA: u8 = 0x01;
pub const ETAPA_ENTRADA: u8 = 0x02;
pub const ETAPA_SALIDA: u8 = 0x04;

// Registros internos.
pub const FPDCTL: u16 = 0xFC00;
pub const HW_VERSION: u16 = 0xFC01;
pub const CLK_DIV: u16 = 0xFC03;
pub const SFSM_ED: u16 = 0xFC04;
pub const SSC_DIV_N_0: u16 = 0xFC07;
pub const SSC_CTL1: u16 = 0xFC09;
pub const SSC_CTL2: u16 = 0xFC0A;
pub const CFG_MODE: u16 = 0xFC0E;
pub const CFG_MODE_1: u16 = 0xFC0F;
pub const CD_DEGLITCH_WIDTH: u16 = 0xFC20;
pub const CD_DEGLITCH_EN: u16 = 0xFC21;
pub const SD_VPCLK0_CTL: u16 = 0xFC2A;
pub const SD_VPCLK1_CTL: u16 = 0xFC2B;
pub const CARD_CLK_SOURCE: u16 = 0xFC2E;
pub const SYS_DUMMY0: u16 = 0xFC30;
pub const CARD_SHARE_MODE: u16 = 0xFD51;
pub const CARD_DRIVE_SEL: u16 = 0xFD52;
pub const CARD_STOP: u16 = 0xFD53;
pub const CARD_OE: u16 = 0xFD54;
pub const CARD_GPIO: u16 = 0xFD56;
pub const SD30_DRIVE_SEL: u16 = 0xFD57;
pub const CARD_DMA1_CTL: u16 = 0xFD5C;
pub const CARD_DATA_SOURCE: u16 = 0xFD5D;
pub const CARD_SELECT: u16 = 0xFD5E;
pub const CARD_PULL_CTL1: u16 = 0xFD60;
pub const CARD_PULL_CTL2: u16 = 0xFD61;
pub const CARD_PULL_CTL3: u16 = 0xFD62;
pub const CARD_PULL_CTL4: u16 = 0xFD63;
pub const CARD_PULL_CTL5: u16 = 0xFD64;
pub const CARD_PULL_CTL6: u16 = 0xFD65;
pub const CARD_EXIST: u16 = 0xFD6F;
pub const CARD_INT_PEND: u16 = 0xFD71;
pub const CARD_CLK_EN: u16 = 0xFD79;
pub const CARD_PWR_CTL: u16 = 0xFD7A;
pub const LDO_POWER_CFG: u16 = 0xFD7B;
pub const OCPCTL: u16 = 0xFD80;
pub const OCPPARA1: u16 = 0xFD81;
pub const OCPPARA2: u16 = 0xFD82;
pub const OCPSTAT: u16 = 0xFD83;
pub const SD_CFG1: u16 = 0xFDA0;
pub const SD_CFG2: u16 = 0xFDA1;
pub const SD_STAT1: u16 = 0xFDA3;
pub const SD_BUS_STAT: u16 = 0xFDA5;
pub const SD_PAD_CTL: u16 = 0xFDA6;
pub const SD_SAMPLE_POINT_CTL: u16 = 0xFDA7;
pub const SD_PUSH_POINT_CTL: u16 = 0xFDA8;
pub const SD_CMD0: u16 = 0xFDA9;
pub const SD_CMD1: u16 = 0xFDAA;
pub const SD_BYTE_CNT_L: u16 = 0xFDAF;
pub const SD_BYTE_CNT_H: u16 = 0xFDB0;
pub const SD_BLOCK_CNT_L: u16 = 0xFDB1;
pub const SD_BLOCK_CNT_H: u16 = 0xFDB2;
pub const SD_TRANSFER: u16 = 0xFDB3;
pub const SD_DATA_STATE: u16 = 0xFDB6;
pub const HS_VCONTROL: u16 = 0xFE26;
pub const HS_VSTAIN: u16 = 0xFE27;
pub const HS_VLOADM: u16 = 0xFE28;
pub const MC_FIFO_CTL: u16 = 0xFF02;
pub const MC_DMA_CTL: u16 = 0xFF10;
pub const MC_DMA_TC0: u16 = 0xFF11;
pub const MC_DMA_TC1: u16 = 0xFF12;
pub const MC_DMA_TC2: u16 = 0xFF13;
pub const MC_DMA_TC3: u16 = 0xFF14;
pub const MC_DMA_RST: u16 = 0xFF15;
pub const PPBUF_BASE2: u16 = 0xFA00;

// Alimentación.
pub const POWER_MASK: u8 = 0x03;
pub const POWER_ON: u8 = 0x00;
pub const PARTIAL_POWER_ON: u8 = 0x02;
pub const POWER_OFF: u8 = 0x03;
pub const LDO3318_PWR_MASK: u8 = 0x0C;
pub const LDO_ON: u8 = 0x00;
pub const LDO_SUSPEND: u8 = 0x08;
pub const FORCE_LDO_POWERB: u8 = 0x60;
pub const TUNE_SD18_MASK: u8 = 0x1C;
pub const TUNE_SD18_1V8: u8 = 0x04;
pub const TUNE_SD18_3V3: u8 = 0x1C;

// Reloj.
pub const CLK_CHANGE: u8 = 0x80;
pub const SSC_POWER_MASK: u8 = 0x01;
pub const SSC_POWER_DOWN: u8 = 0x01;
pub const SSC_POWER_ON: u8 = 0x00;
pub const SSC_RSTB: u8 = 0x80;
pub const SSC_8X_EN: u8 = 0x40;
pub const SSC_SEL_4M: u8 = 0x10;
pub const SSC_DEPTH_MASK: u8 = 0x03;
pub const SSC_DEPTH_2M: u8 = 0x01;
pub const SSC_DEPTH_1M: u8 = 0x02;
pub const SSC_DEPTH_512K: u8 = 0x03;
pub const PHASE_NOT_RESET: u8 = 0x40;
pub const PHASE_MASK: u8 = 0x0F;
/// Divisor N del PLL: mínimo y máximo.
pub const MIN_DIV_N: u32 = 60;
pub const MAX_DIV_N: u32 = 120;
pub const CRC_FIX_CLK: u8 = 0x00;
pub const CRC_VAR_CLK0: u8 = 0x01;
pub const SD30_FIX_CLK: u8 = 0x00;
pub const SD30_VAR_CLK0: u8 = 0x04;
pub const SAMPLE_VAR_CLK1: u8 = 0x20;

// Motor SD.
pub const SD_CLK_DIVIDE_MASK: u8 = 0xC0;
pub const SD_CLK_DIVIDE_0: u8 = 0x00;
pub const SD_CLK_DIVIDE_128: u8 = 0x80;
pub const SD_BUS_WIDTH_MASK: u8 = 0x03;
pub const SD_BUS_WIDTH_1BIT: u8 = 0x00;
pub const SD_BUS_WIDTH_4BIT: u8 = 0x01;
pub const SD_ASYNC_FIFO_RST: u8 = 0x10;
pub const SD_MODE_MASK: u8 = 0x0C;
pub const SD_20_MODE: u8 = 0x00;
pub const SD_DDR_MODE: u8 = 0x04;
pub const SD_30_MODE: u8 = 0x08;
pub const SD_NO_CALCULATE_CRC7: u8 = 0x80;
pub const SD_NO_CHECK_CRC7: u8 = 0x04;
pub const SD_RSP_LEN_6: u8 = 0x01;
pub const SD_RSP_TYPE_R0: u8 = 0x04;
pub const SD_RSP_TYPE_R1: u8 = 0x01;
pub const SD_RSP_TYPE_R1B: u8 = 0x09;
pub const SD_RSP_TYPE_R2: u8 = 0x02;
pub const SD_RSP_TYPE_R3: u8 = 0x05;
pub const SD_CRC7_ERR: u8 = 0x80;
pub const SD_CRC16_ERR: u8 = 0x40;
pub const SD_CRC_WRITE_ERR: u8 = 0x20;
pub const SD_CLK_TOGGLE_EN: u8 = 0x80;
pub const SD_CLK_FORCE_STOP: u8 = 0x40;
pub const SD_DAT0_STATUS: u8 = 0x02;
pub const SD_IO_USING_1V8: u8 = 0x80;
pub const DDR_VAR_RX_DAT: u8 = 0x80;
pub const DDR_VAR_RX_CMD: u8 = 0x20;
pub const DDR_VAR_TX_CMD_DAT: u8 = 0x80;
pub const SD20_RX_SEL_MASK: u8 = 0x08;
pub const SD20_RX_14_DELAY: u8 = 0x08;
pub const SD20_TX_SEL_MASK: u8 = 0x10;
pub const SD20_TX_14_AHEAD: u8 = 0x10;
pub const SD_TRANSFER_START: u8 = 0x80;
pub const SD_TRANSFER_END: u8 = 0x40;
pub const SD_STAT_IDLE: u8 = 0x20;
pub const SD_TRANSFER_ERR: u8 = 0x10;
pub const SD_TM_AUTO_WRITE_2: u8 = 0x0A;
pub const SD_TM_AUTO_WRITE_3: u8 = 0x01;
pub const SD_TM_AUTO_READ_3: u8 = 0x05;
pub const SD_TM_CMD_RSP: u8 = 0x08;
pub const SD_TM_NORMAL_READ: u8 = 0x0C;
pub const SD_TM_AUTO_TUNING: u8 = 0x0F;
pub const SD_DATA_IDLE: u8 = 0x80;

pub const PINGPONG_BUFFER: u8 = 0x01;
pub const RING_BUFFER: u8 = 0x00;
pub const SD_OUTPUT_EN: u8 = 0x04;
pub const SD_STOP: u8 = 0x04;
pub const SD_CLR_ERR: u8 = 0x40;
pub const SD_CLK_EN: u8 = 0x04;
pub const SD_MOD_SEL: u8 = 2;
pub const CARD_SHARE_MASK: u8 = 0x03;
pub const CARD_SHARE_SD: u8 = 0x01;
pub const CARD_SHARE_LQFP_SEL: u8 = 0x04;

// Estado de la tarjeta, ya compuesto de CARD_EXIST y OCPSTAT.
pub const SD_CD: u16 = 0x01;
pub const SD_WP: u16 = 0x08;
/// Sobrecorriente (los dos bits que da OCPSTAT, corridos 4).
pub const OCP_HUBO: u16 = 0x30;
pub const MS_OCP_DETECT_EN: u8 = 0x08;
pub const MS_OCP_CLEAR: u8 = 0x01;

// Arranque.
pub const HW_VER_MASK: u8 = 0x0F;
pub const XTAL_FREE: u8 = 0x80;
pub const CLK_MODE_MASK: u8 = 0x03;
pub const CLK_MODE_NON_XTAL: u8 = 0x01;
pub const RTS5179: u8 = 0x02;
pub const NYET_EN: u8 = 0x01;
pub const NYET_MASK: u8 = 0x01;
pub const XD_CD_DEGLITCH_EN: u8 = 0x04;
pub const SD30_DRIVE_MASK: u8 = 0x07;
pub const DRIVER_TYPE_D: u8 = 0x01;
pub const SD20_DRIVE_MASK: u8 = 0x03;
pub const EXTEND_DMA1_ASYNC_SIGNAL: u8 = 0x02;
pub const CARD_INTS: u8 = 0x1C;
pub const FIFO_FLUSH: u8 = 0x01;
pub const DMA_RESET: u8 = 0x01;
pub const DMA_DIR_TO_CARD: u8 = 0x00;
pub const DMA_DIR_FROM_CARD: u8 = 0x02;
pub const DMA_EN: u8 = 0x01;
pub const DMA_512: u8 = 0x08;
pub const DMA_PACK_SIZE_MASK: u8 = 0x0C;
