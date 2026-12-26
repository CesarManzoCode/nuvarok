//! Registros de la familia Yukon (primera generación). Fuentes: investigación
//! I-080.

pub const B0_CTST: usize = 0x0004;
pub const B0_LED: usize = 0x0006;
pub const B0_POWER_CTRL: usize = 0x0007;
pub const B0_ISRC: usize = 0x0008;
pub const B0_IMSK: usize = 0x000c;
pub const B0_HWE_ISRC: usize = 0x0010;
pub const B0_HWE_IMSK: usize = 0x0014;
pub const B0_SP_ISRC: usize = 0x0018;
pub const B2_MAC_1: usize = 0x0100;
pub const B2_PMD_TYP: usize = 0x0119;
pub const B2_MAC_CFG: usize = 0x011a;
pub const B2_CHIP_ID: usize = 0x011b;
pub const B2_E_0: usize = 0x011c;
pub const B2_E_1: usize = 0x011d;
pub const B2_FAR: usize = 0x0120;
pub const B2_TI_CTRL: usize = 0x0138;
pub const B2_IRQM_INI: usize = 0x0140;
pub const B2_IRQM_CTRL: usize = 0x0148;
pub const B2_IRQM_MSK: usize = 0x014c;
pub const B2_TST_CTRL1: usize = 0x0158;
pub const B2_TST_CTRL2: usize = 0x0159;
pub const B2_GP_IO: usize = 0x015c;
/// Doce plazos consecutivos de la interfaz de la memoria interna.
pub const B3_RI_PLAZOS: usize = 0x0190;
pub const B3_RI_CTRL: usize = 0x01a0;
pub const B3_PA_CTRL: usize = 0x01f0;
pub const TXA_CTRL: usize = 0x0210;

pub const CS_RST_SET: u8 = 1 << 0;
pub const CS_RST_CLR: u8 = 1 << 1;
pub const CS_MRST_CLR: u8 = 1 << 3;
pub const CS_CLK_RUN: u16 = 1 << 11 | 1 << 12 | 1 << 13;
pub const CS_BUS: u16 = 1 << 8 | 1 << 9;
pub const PC_VAUX_ENA: u8 = 1 << 7;
pub const PC_VCC_ENA: u8 = 1 << 5;
pub const PC_VAUX_ON: u8 = 1 << 3;
pub const PC_VAUX_OFF: u8 = 1 << 2;
pub const PC_VCC_ON: u8 = 1 << 1;
pub const PC_VCC_OFF: u8 = 1 << 0;
pub const TST_CFG_WRITE_ON: u8 = 1 << 1;
pub const TST_CFG_WRITE_OFF: u8 = 1 << 0;
pub const CFG_SNG_MAC: u8 = 1 << 0;
pub const CHIP_ID_GENESIS: u8 = 0x0a;
pub const CHIP_ID_YUKON: u8 = 0xb0;
pub const CHIP_ID_YUKON_LITE: u8 = 0xb1;
pub const CHIP_ID_YUKON_LP: u8 = 0xb2;
pub const REV_YU_LITE_A3: u8 = 7;
pub const PHY_TIPO_COBRE_MARVELL: u8 = 2;
pub const GP_DIR_9: u32 = 1 << 25;
pub const GP_IO_9: u32 = 1 << 9;
pub const TIM_CLR_IRQ: u8 = 1 << 0;
pub const TIM_STOP: u8 = 1 << 1;
pub const TIM_START: u32 = 1 << 2;
pub const LED_STAT_ON: u8 = 1 << 1;
pub const RI_RST_CLR: u16 = 1 << 1;
pub const RI_CLR_WR_PERR: u16 = 1 << 8;
pub const RI_CLR_RD_PERR: u16 = 1 << 9;
pub const RI_PLAZO: u8 = 36;
pub const PA_CLR_TO_RX1: u16 = 1 << 10;
pub const PA_CLR_TO_TX1: u16 = 1 << 12;
pub const TXA_ENA_ARB: u8 = 1 << 1;

pub const IS_XA1_F: u32 = 1 << 7;
pub const IS_R1_F: u32 = 1 << 16;
pub const IS_MAC1: u32 = 1 << 21;
pub const IS_EXT_REG: u32 = 1 << 23;
pub const IS_PA_TO_TX1: u32 = 1 << 27;
pub const IS_PA_TO_RX1: u32 = 1 << 29;
pub const IS_HW_ERR: u32 = 1 << 31;
pub const IS_PUERTO1: u32 = IS_XA1_F | IS_R1_F | IS_MAC1 | IS_PA_TO_TX1 | IS_PA_TO_RX1;
pub const IS_IRQ_SENSOR: u32 = 1 << 12;
pub const IS_IRQ_STAT: u32 = 1 << 10;
/// Errores de bus, de paridad y de la memoria interna.
pub const IS_ERR_MSK: u32 = 1 << 11 | 1 << 10 | 0x3f;

// Configuración PCI propia.
pub const PCI_DEV_REG1: u32 = 0x40;
pub const PCI_PHY_COMA: u32 = 0x0800_0000;

// Colas (BMU) y memoria interna del puerto 1.
const Q_BASE: usize = 0x0400;
const RB_BASE: usize = 0x0800;
pub const Q_R1: usize = 0x0000;
pub const Q_XA1: usize = 0x0280;
pub const fn cola(q: usize, r: usize) -> usize {
    Q_BASE + q + r
}
pub const fn memoria(q: usize, r: usize) -> usize {
    RB_BASE + q + r
}
pub const Q_DA_L: usize = 0x20;
pub const Q_DA_H: usize = 0x24;
pub const Q_CSR: usize = 0x34;
pub const Q_F: usize = 0x38;
pub const CSR_IRQ_CL_F: u8 = 1 << 1;
pub const CSR_IRQ_CL_P: u32 = 1 << 3;
pub const CSR_START: u8 = 1 << 4;
pub const CSR_STOP: u8 = 1 << 5;
pub const CSR_SET_RESET: u32 = 1 << 20 | 1 << 18 | 1 << 16 | 1 << 14 | 1 << 12 | 1 << 10 | 1 << 8;
pub const CSR_CLR_RESET: u32 = 1 << 21 | 1 << 19 | 1 << 17 | 1 << 15 | 1 << 13 | 1 << 11 | 1 << 9;
pub const RB_START: usize = 0x00;
pub const RB_END: usize = 0x04;
pub const RB_WP: usize = 0x08;
pub const RB_RP: usize = 0x0c;
pub const RB_RX_UTPP: usize = 0x10;
pub const RB_RX_LTPP: usize = 0x14;
pub const RB_CTRL: usize = 0x28;
pub const RB_RST_SET: u8 = 1 << 0;
pub const RB_RST_CLR: u8 = 1 << 1;
pub const RB_DIS_OP_MD: u8 = 1 << 2;
pub const RB_ENA_OP_MD: u8 = 1 << 3;
pub const RB_ENA_STFWD: u8 = 1 << 5;

// GMAC del puerto 1.
pub const RX_GMF_CTRL_T: usize = 0x0c48;
pub const RX_GMF_FL_MSK: usize = 0x0c4c;
pub const RX_GMF_FL_THR: usize = 0x0c50;
pub const TX_GMF_CTRL_T: usize = 0x0d48;
pub const GMAC_CTRL: usize = 0x0f00;
pub const GPHY_CTRL: usize = 0x0f04;
pub const GMAC_IRQ_SRC: usize = 0x0f08;
pub const GMAC_IRQ_MSK: usize = 0x0f0c;
pub const GMAC_LINK_CTRL: usize = 0x0f10;
pub const WOL_CTRL_STAT: usize = 0x0f20;
pub const WOL_MAC_ADDR: usize = 0x0f24;

pub const GMF_RST_SET: u16 = 1 << 0;
pub const GMF_RST_CLR: u16 = 1 << 1;
pub const GMF_OPER_ON: u16 = 1 << 3;
pub const GMF_CLI_TX_PE: u16 = 1 << 4;
pub const GMF_CLI_RX_FO: u16 = 1 << 5;
pub const GMF_CLI_TX_FU: u16 = 1 << 6;
pub const GMF_RX_F_FL_ON: u16 = 1 << 7;
/// CRC, desborde, error MII, control malo, tamaño imposible y charla.
pub const RX_FF_FL_MSK: u16 = 1 << 1 | 1 << 0 | 1 << 5 | 1 << 6 | 1 << 11 | 1 << 12;
pub const RX_GMF_FL_THR_DEF: u16 = 0x0a;

pub const GMC_RST_SET: u32 = 1 << 0;
pub const GMC_RST_CLR: u32 = 1 << 1;
pub const GMC_PAUSE_OFF: u32 = 1 << 2;
pub const GMC_PAUSE_ON: u32 = 1 << 3;
pub const GPC_RST_SET: u32 = 1 << 0;
pub const GPC_RST_CLR: u32 = 1 << 1;
pub const GPC_ENA_PAUSE: u32 = 1 << 13;
pub const GPC_ANEG_1: u32 = 1 << 14;
pub const GPC_ANEG_TODOS: u32 = 1 << 19 | 1 << 14 | 1 << 15 | 1 << 16;
pub const GPC_ENA_XC: u32 = 1 << 18;
pub const GPC_MODO: u32 = 0xf << 20;
pub const GPC_MODO_FIBRA: u32 = 0x7 << 20;
pub const GPC_DIS_SLEEP: u32 = 1 << 24;
pub const GPC_DIS_FC: u32 = 1 << 25;
pub const GPC_INT_POL_HI: u32 = 1 << 27;
pub const GMLC_RST_SET: u16 = 1 << 0;
pub const GMLC_RST_CLR: u16 = 1 << 1;
pub const GM_IS_RX_FF_OR: u8 = 1 << 1;
pub const GM_IS_TX_FF_UR: u8 = 1 << 3;

/// Base de los registros propios del GMAC del puerto 1.
pub const GMAC: usize = 0x2800;
pub const GM_GP_CTRL: usize = 0x0004;
pub const GM_TX_CTRL: usize = 0x0008;
pub const GM_RX_CTRL: usize = 0x000c;
pub const GM_TX_FLOW_CTRL: usize = 0x0010;
pub const GM_TX_PARAM: usize = 0x0014;
pub const GM_SERIAL_MODE: usize = 0x0018;
pub const GM_SRC_ADDR_1: usize = 0x001c;
pub const GM_SRC_ADDR_2: usize = 0x0028;
pub const GM_MC_ADDR_H1: usize = 0x0034;
pub const GM_IRQ_MASCARAS: [usize; 3] = [0x0050, 0x0054, 0x0058];
pub const GM_SMI_CTRL: usize = 0x0080;
pub const GM_SMI_DATA: usize = 0x0084;
pub const GM_PHY_ADDR: usize = 0x0088;
pub const GM_MIB: usize = 0x0100;
pub const GM_MIB_CUENTA: usize = 44;

pub const GM_GPCR_AU_ALL_DIS: u16 = 1 << 0 | 1 << 1 | 1 << 2;
pub const GM_GPCR_SPEED_100: u16 = 1 << 3;
pub const GM_GPCR_DUP_FULL: u16 = 1 << 5;
pub const GM_GPCR_GIGS_ENA: u16 = 1 << 7;
pub const GM_GPCR_RX_ENA: u16 = 1 << 11;
pub const GM_GPCR_TX_ENA: u16 = 1 << 12;
pub const GM_GPCR_SIN_PAUSA: u16 = 1 << 13 | 1 << 4 | 1 << 1;
pub const GM_TXCR_VALOR: u16 = 4 << 10;
pub const GM_RXCR_UCF_ENA: u16 = 1 << 15;
pub const GM_RXCR_MCF_ENA: u16 = 1 << 14;
pub const GM_RXCR_CRC_DIS: u16 = 1 << 13;
/// Largo de atasco 3, separación 0xb y atasco a datos 0x1c.
pub const GM_TX_PARAM_VALOR: u16 = 3 << 14 | 0x0b << 9 | 0x1c << 4;
/// Ciegas 4 y separación de datos 0x1e; se aceptan tramas con VLAN.
pub const GM_SMOD_VALOR: u16 = 4 << 11 | 1 << 9 | 0x1e;
pub const GM_SMOD_JUMBO: u16 = 1 << 8;
pub const GM_PAR_MIB_CLR: u16 = 1 << 5;
pub const SMI_OCUPADO: u16 = 1 << 3;
pub const SMI_LEIDO: u16 = 1 << 4;
pub const SMI_LEER: u16 = 1 << 5;

// Estado de una recibida.
pub const GMR_FS_RX_OK: u32 = 1 << 8;
/// CRC, demasiado larga, MII, control de flujo (bueno o malo) y charla.
pub const GMR_FS_ERRORES: u32 = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 12;

// PHY Marvell.
pub const PHY_PHY_CTRL: u8 = 0x10;
pub const PHY_PHY_STAT: u8 = 0x11;
pub const PHY_INT_MASK: u8 = 0x12;
pub const PHY_INT_STAT: u8 = 0x13;
pub const PHY_EXT_CTRL: u8 = 0x14;
pub const PHY_CT_RESET: u16 = 1 << 15;
pub const PHY_CT_SP100: u16 = 1 << 13;
pub const PHY_CT_ANE: u16 = 1 << 12;
pub const PHY_CT_PDOWN: u16 = 1 << 11;
pub const PHY_CT_RE_CFG: u16 = 1 << 9;
pub const PHY_CT_DUP_MD: u16 = 1 << 8;
pub const PHY_PC_POL_R_DIS: u16 = 1 << 1;
/// Bajadas de velocidad y reloj de 25 MHz hacia el MAC.
pub const PHY_EC_MASCARA: u16 = 3 << 10 | 3 << 8 | 7 << 4;
pub const PHY_EC_VALOR: u16 = 1 << 8 | 7 << 4;
pub const PHY_IS_AN: u16 = 1 << 15 | 1 << 11;
pub const PHY_IS_NORMAL: u16 = 1 << 15 | 1 << 14 | 1 << 10 | 1 << 7;
pub const PHY_PS_LINK_UP: u16 = 1 << 10;
pub const PHY_PS_RESUELTO: u16 = 1 << 11;
pub const PHY_PS_FULL: u16 = 1 << 13;
pub const PHY_PS_PAUSAS: u16 = 1 << 2 | 1 << 3;

// Control de un descriptor.
pub const BMU_OWN: u32 = 1 << 31;
pub const BMU_STF: u32 = 1 << 30;
pub const BMU_EOF: u32 = 1 << 29;
pub const BMU_IRQ_EOF: u32 = 1 << 27;
pub const BMU_SW: u32 = 1 << 24;
pub const BMU_CHECK: u32 = 0x55 << 16;
pub const BMU_TCP_CHECK: u32 = 0x56 << 16;
pub const BMU_UDP_CHECK: u32 = 0x57 << 16;
