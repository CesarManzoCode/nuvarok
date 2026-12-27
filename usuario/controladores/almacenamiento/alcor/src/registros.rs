//! Registros y bits de los lectores Alcor Micro AU6601, AU6621 y AU6625.
//! No hay documentación del fabricante: las fuentes están en I-102.

pub const SDMA_ADDR: usize = 0x00;
/// En el AU6621 es la cuenta de páginas; en los otros, la frontera de DMA.
pub const DMA_BOUNDARY: usize = 0x05;
pub const BUFFER: usize = 0x08;
pub const CMD_OPCODE: usize = 0x23;
pub const CMD_ARG: usize = 0x24;
pub const CMD_RSP: [usize; 4] = [0x30, 0x34, 0x38, 0x3C];
pub const TIME_OUT_CTRL: usize = 0x69;
pub const BLOCK_SIZE: usize = 0x6C;
pub const POWER_CONTROL: usize = 0x70;
pub const CLK_SELECT: usize = 0x72;
pub const INTERFACE_MODE_CTRL: usize = 0x74;
pub const ACTIVE_CTRL: usize = 0x75;
pub const DETECT_STATUS: usize = 0x76;
pub const SW_RESET: usize = 0x79;
pub const OUTPUT_ENABLE: usize = 0x7A;
pub const PAD_DRIVE0: usize = 0x7B;
pub const PAD_DRIVE1: usize = 0x7C;
pub const PAD_DRIVE2: usize = 0x7D;
pub const CMD_XFER_CTRL: usize = 0x81;
pub const BUS_CTRL: usize = 0x82;
pub const DATA_XFER_CTRL: usize = 0x83;
pub const DATA_PIN_STATE: usize = 0x84;
pub const OPT: usize = 0x85;
pub const CLK_DELAY: usize = 0x86;
pub const INT_STATUS: usize = 0x90;
pub const INT_ENABLE: usize = 0x94;
pub const MS_INT_ENABLE: usize = 0xB4;
/// Hasta dónde llegan los registros que se usan.
pub const VENTANA: usize = 0xB8;

// CLK_SELECT (16 bits): fuente, habilitación y, desde el bit 8, divisor - 1.
pub const CLK_31_25_MHZ: u16 = 0x00;
pub const CLK_48_MHZ: u16 = 0x10;
pub const CLK_125_MHZ: u16 = 0x20;
pub const CLK_384_MHZ: u16 = 0x30;
pub const CLK_ENABLE: u16 = 0x01;
pub const CLK_DIVISOR_DESDE: u32 = 8;

pub const SD_CARD_WP: u8 = 0x01;
/// ACTIVE_CTRL, OUTPUT_ENABLE y POWER_CONTROL comparten los bits.
pub const SD_CARD: u8 = 0x01;
pub const DETECT_EN: u8 = 0x80;
pub const DETECT_STATUS_M: u8 = 0x0F;
pub const SD_DETECTED: u8 = 0x01;

pub const BUF_CTRL_RESET: u8 = 0x80;
pub const RESET_DATA: u8 = 0x08;
pub const RESET_CMD: u8 = 0x01;

pub const CMD_17_BYTE_CRC: u8 = 0xC0;
pub const CMD_6_BYTE_WO_CRC: u8 = 0x80;
pub const CMD_6_BYTE_CRC: u8 = 0x40;
pub const CMD_START_XFER: u8 = 0x20;
pub const CMD_STOP_WAIT_RDY: u8 = 0x10;
pub const CMD_NO_RESP: u8 = 0x00;

pub const BUS_WIDTH_4BIT: u8 = 0x20;
pub const BUS_WIDTH_1BIT: u8 = 0x00;

pub const DATA_WRITE: u8 = 0x80;
pub const DATA_DMA_MODE: u8 = 0x40;
pub const DATA_START_XFER: u8 = 0x01;

pub const BUS_STAT_DAT_MASK: u8 = 0x0F;

pub const OPT_SD_18V: u8 = 0x01;
/// CLK_DELAY: flancos de datos y de órdenes.
pub const CLK_POSITIVE_EDGE_ALL: u8 = 0xC0;
/// Valor de CLK_DELAY al alimentar.
pub const CLK_DELAY_INICIAL: u8 = 0x20;
/// Plazo del motor, el del controlador de origen (unidad sin documentar).
pub const PLAZO_DEL_MOTOR: u8 = 0x7D;

pub const INT_CMD_END: u32 = 1 << 0;
pub const INT_DATA_END: u32 = 1 << 1;
pub const INT_DMA_END: u32 = 1 << 3;
pub const INT_WRITE_BUF_RDY: u32 = 1 << 4;
pub const INT_READ_BUF_RDY: u32 = 1 << 5;
pub const INT_CARD_REMOVE: u32 = 1 << 6;
pub const INT_CARD_INSERT: u32 = 1 << 7;
pub const INT_OVER_CURRENT_ERR: u32 = 1 << 8;
pub const INT_CMD_TIMEOUT_ERR: u32 = 1 << 16;
pub const INT_CMD_CRC_ERR: u32 = 1 << 17;
pub const INT_CMD_END_BIT_ERR: u32 = 1 << 18;
pub const INT_CMD_INDEX_ERR: u32 = 1 << 19;
pub const INT_DATA_TIMEOUT_ERR: u32 = 1 << 20;
pub const INT_DATA_CRC_ERR: u32 = 1 << 21;
pub const INT_DATA_END_BIT_ERR: u32 = 1 << 22;

pub const INT_CMD_ERRORES: u32 = INT_CMD_TIMEOUT_ERR | INT_CMD_CRC_ERR | INT_CMD_END_BIT_ERR | INT_CMD_INDEX_ERR;
pub const INT_DATA_ERRORES: u32 = INT_DATA_TIMEOUT_ERR | INT_DATA_CRC_ERR | INT_DATA_END_BIT_ERR;
/// Lo de la transferencia en curso.
pub const INT_DE_ORDEN: u32 =
    INT_CMD_END | INT_DATA_END | INT_DMA_END | INT_WRITE_BUF_RDY | INT_READ_BUF_RDY | INT_CMD_ERRORES | INT_DATA_ERRORES;
/// Lo de la ranura.
pub const INT_DE_TARJETA: u32 = INT_CARD_REMOVE | INT_CARD_INSERT | INT_OVER_CURRENT_ERR;

// PCIe: registro de control del enlace, desde su capacidad.
pub const PCIE_LNKCTL: u32 = 0x10;
pub const PCIE_LNKCTL_ASPMC: u16 = 0x0003;
