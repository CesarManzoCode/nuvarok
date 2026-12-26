//! Registros de la familia Yukon-2, puerto 1. Fuentes: investigación I-080.

pub const B0_CTST: usize = 0x0004;
pub const B0_POWER_CTRL: usize = 0x0007;
pub const B0_IMSK: usize = 0x000c;
pub const B0_HWE_ISRC: usize = 0x0010;
pub const B0_HWE_IMSK: usize = 0x0014;
pub const B0_Y2_SP_ISRC2: usize = 0x001c;
pub const B0_Y2_SP_LISR: usize = 0x0028;
pub const B0_Y2_SP_ICR: usize = 0x002c;
pub const B2_MAC_1: usize = 0x0100;
pub const B2_PMD_TYP: usize = 0x0119;
pub const B2_MAC_CFG: usize = 0x011a;
pub const B2_CHIP_ID: usize = 0x011b;
pub const B2_E_0: usize = 0x011c;
pub const B2_Y2_CLK_GATE: usize = 0x011d;
pub const B2_Y2_HW_RES: usize = 0x011e;
pub const B2_Y2_CLK_CTRL: usize = 0x0120;
pub const B2_TI_CTRL: usize = 0x0138;
pub const B2_TST_CTRL1: usize = 0x0158;
pub const B2_GP_IO: usize = 0x015c;
pub const B2_I2C_IRQ: usize = 0x0168;
pub const B3_RI_PLAZOS: usize = 0x0190;
pub const B3_RI_CTRL: usize = 0x01a0;
pub const TXA_CTRL: usize = 0x0210;
pub const B28_DPT_CTRL: usize = 0x0e08;
pub const GMAC_TI_ST_CTRL: usize = 0x0e18;
pub const CPU_WDOG: usize = 0x0e48;
/// Estado y orden del procesador de gestión (ASF) según el chip.
pub const HCU_CCSR: usize = 0x0e68;
pub const Y2_CFG_AER_UNCOR: usize = 0x1d00 + 4;

pub const CS_RST_SET: u8 = 1 << 0;
pub const CS_RST_CLR: u8 = 1 << 1;
pub const CS_MRST_CLR: u8 = 1 << 3;
pub const Y2_ASF_RESET: u8 = 1 << 3;
pub const Y2_LED_STAT_OFF: u16 = 1 << 8;
pub const Y2_LED_STAT_ON: u16 = 1 << 9;
pub const Y2_ASF_DISABLE: u16 = 1 << 12;
pub const Y2_HW_WOL_OFF: u16 = 1 << 14;
pub const Y2_HW_WOL_ON: u16 = 1 << 15;
/// AHB_RST, modo de reinicio, estado del micro y divisor de su reloj.
pub const HCU_CCSR_LIMPIAR: u16 = 1 << 9 | 1 << 8 | 3 | 3 << 3;
pub const PC_ENCENDIDO: u8 = 1 << 7 | 1 << 5 | 1 << 2 | 1 << 1;
pub const PC_AUXILIAR: u8 = 1 << 7 | 1 << 5 | 1 << 3 | 1 << 0;
pub const Y2_CLK_DIV_DIS: u32 = 1 << 0;
/// Relojes apagados de los dos enlaces.
pub const CLK_GATE_DIS: u8 = 0xbb;
pub const Y2_STATUS_LNK2_INAC: u8 = 1 << 7;
pub const CFG_DUAL_MAC_MSK: u8 = 3;
pub const TST_CFG_WRITE_ON: u8 = 1 << 1;
pub const TST_CFG_WRITE_OFF: u8 = 1 << 0;
pub const TIM_CLR_IRQ: u8 = 1 << 0;
pub const TIM_STOP: u8 = 1 << 1;
pub const TIM_START: u8 = 1 << 2;
pub const DPT_STOP: u32 = 1 << 0;
pub const GMT_ST_CLR_IRQ: u8 = 1 << 0;
pub const GMT_ST_STOP: u8 = 1 << 1;
pub const RI_RST_CLR: u8 = 1 << 1;
pub const RI_PLAZO: u8 = 36;
pub const TXA_ENA_ARB: u8 = 1 << 1;

// Configuración PCI propia.
pub const PCI_DEV_REG1: u32 = 0x40;
pub const PCI_DEV_REG3: u32 = 0x80;
pub const PCI_DEV_REG4: u32 = 0x84;
pub const PCI_DEV_REG5: u32 = 0x88;
pub const PCI_CFG_REG_1: u32 = 0x94;
pub const PCI_Y2_PHY1_POWD: u32 = 1 << 26;
pub const PCI_Y2_PHY1_COMA: u32 = 1 << 28;
pub const P_ASPM_CONTROL_MSK: u32 = 0xc000;
pub const P_CTL_TIM_VMAIN_AV_MSK: u32 = 3 << 27;
pub const P_CLK_MACSEC_DIS: u32 = 1 << 17;
pub const GLB_GPIO_STAT_RACE_DIS: u32 = 1 << 13;

// Interrupciones.
pub const Y2_IS_CHK_TXA1: u32 = 1 << 0;
pub const Y2_IS_CHK_RX1: u32 = 1 << 2;
pub const Y2_IS_IRQ_MAC1: u32 = 1 << 3;
pub const Y2_IS_IRQ_PHY1: u32 = 1 << 4;
pub const Y2_IS_PCI_EXP: u32 = 1 << 25;
pub const Y2_IS_STAT_BMU: u32 = 1 << 30;
pub const Y2_IS_HW_ERR: u32 = 1 << 31;
/// Desborde de sello de tiempo, errores de bus y paridad del puerto 1.
pub const Y2_HWE_MASCARA: u32 = 1 << 29 | 1 << 27 | 1 << 26 | 0x3f;

// Lista de estado.
pub const STAT_CTRL: usize = 0x0e80;
pub const STAT_LAST_IDX: usize = 0x0e84;
pub const STAT_LIST_ADDR_LO: usize = 0x0e88;
pub const STAT_LIST_ADDR_HI: usize = 0x0e8c;
pub const STAT_TX_IDX_TH: usize = 0x0e98;
pub const STAT_PUT_IDX: usize = 0x0e9c;
pub const STAT_FIFO_WM: usize = 0x0eac;
pub const STAT_FIFO_ISR_WM: usize = 0x0ead;
pub const STAT_LEV_TIMER_INI: usize = 0x0eb0;
pub const STAT_LEV_TIMER_CTRL: usize = 0x0eb8;
pub const STAT_TX_TIMER_INI: usize = 0x0ec0;
pub const STAT_TX_TIMER_CTRL: usize = 0x0ec8;
pub const STAT_ISR_TIMER_INI: usize = 0x0ed0;
pub const STAT_ISR_TIMER_CTRL: usize = 0x0ed8;
pub const SC_STAT_RST_SET: u32 = 1 << 0;
pub const SC_STAT_RST_CLR: u32 = 1 << 1;
pub const SC_STAT_OP_ON: u32 = 1 << 3;
pub const SC_STAT_CLR_IRQ: u32 = 1 << 4;

// Colas, unidades de precarga y memoria interna.
pub const Q_R1: usize = 0x0000;
pub const Q_XS1: usize = 0x0200;
pub const Q_XA1: usize = 0x0280;
pub const fn cola(q: usize, r: usize) -> usize {
    0x0400 + q + r
}
pub const fn precarga(q: usize, r: usize) -> usize {
    0x0450 + q + r
}
pub const fn memoria(q: usize, r: usize) -> usize {
    0x0800 + q + r
}
pub const Q_CSR: usize = 0x34;
pub const Q_TEST: usize = 0x38;
pub const Q_WM: usize = 0x40;
pub const Q_AL: usize = 0x42;
pub const BMU_CLR_RESET: u32 = 1 << 4 | 1 << 2 | 1 << 1;
pub const BMU_OPER_INIT: u32 = 1 << 11 | 1 << 10 | 1 << 8 | 1 << 5 | 1 << 3;
pub const BMU_FIFO_OP_ON: u32 = 1 << 7;
pub const BMU_RST_SET: u32 = 1 << 0;
pub const BMU_STOP: u32 = 1 << 9;
pub const BMU_DIS_RX_CHKSUM: u32 = 1 << 12;
pub const BMU_WM_DEFAULT: u32 = 0x600;
pub const BMU_WM_PEX: u32 = 0x80;
pub const F_M_RX_RAM_DIS: u32 = 1 << 24;
pub const F_TX_CHK_AUTO_OFF: u32 = 1 << 31;
pub const ECU_TXFF_LEV: u16 = 0x01a0;
pub const TBMU_TEST_ARREGLOS: u32 = 1 << 25 | 1 << 27;
pub const PREF_CTRL: usize = 0x00;
pub const PREF_LAST_IDX: usize = 0x04;
pub const PREF_ADDR_LO: usize = 0x08;
pub const PREF_ADDR_HI: usize = 0x0c;
pub const PREF_PUT_IDX: usize = 0x14;
pub const PREF_RST_SET: u32 = 1 << 0;
pub const PREF_RST_CLR: u32 = 1 << 1;
pub const PREF_OP_ON: u32 = 1 << 3;
pub const RB_START: usize = 0x00;
pub const RB_END: usize = 0x04;
pub const RB_WP: usize = 0x08;
pub const RB_RP: usize = 0x0c;
pub const RB_RX_UTPP: usize = 0x10;
pub const RB_RX_LTPP: usize = 0x14;
pub const RB_RX_UTHP: usize = 0x18;
pub const RB_RX_LTHP: usize = 0x1c;
pub const RB_CTRL: usize = 0x28;
pub const RB_RST_SET: u8 = 1 << 0;
pub const RB_RST_CLR: u8 = 1 << 1;
pub const RB_ENA_OP_MD: u8 = 1 << 3;
pub const RB_ENA_STFWD: u8 = 1 << 5;

// FIFO del MAC y control del puerto.
pub const RX_GMF_CTRL_T: usize = 0x0c48;
pub const RX_GMF_FL_MSK: usize = 0x0c4c;
pub const RX_GMF_FL_THR: usize = 0x0c50;
pub const RX_GMF_FL_CTRL: usize = 0x0c52;
pub const RX_GMF_TR_THR: usize = 0x0c54;
pub const RX_GMF_UP_THR: usize = 0x0c58;
pub const RX_GMF_LP_THR: usize = 0x0c5a;
pub const TX_GMF_EA: usize = 0x0d40;
pub const TX_GMF_AE_THR: usize = 0x0d44;
pub const TX_GMF_CTRL_T: usize = 0x0d48;
pub const GMAC_CTRL: usize = 0x0f00;
pub const GPHY_CTRL: usize = 0x0f04;
pub const GMAC_IRQ_SRC: usize = 0x0f08;
pub const GMAC_IRQ_MSK: usize = 0x0f0c;
pub const GMAC_LINK_CTRL: usize = 0x0f10;
pub const WOL_CTRL_STAT: usize = 0x0f20;
pub const WOL_MAC_ADDR: usize = 0x0f24;
pub const GMF_RST_SET: u8 = 1 << 0;
pub const GMF_RST_CLR: u8 = 1 << 1;
pub const GMF_OPER_ON: u32 = 1 << 3;
pub const GMF_CLI_RX_FO: u8 = 1 << 5;
pub const GMF_CLI_TX_FU: u8 = 1 << 6;
pub const GMF_RX_F_FL_ON: u32 = 1 << 7;
pub const GMF_RX_OVER_ON: u32 = 1 << 19;
pub const RX_MACSEC_FLUSH_OFF: u32 = 1 << 22;
pub const RX_VLAN_STRIP_OFF: u32 = 1 << 24;
pub const RX_VLAN_STRIP_ON: u32 = 1 << 25;
pub const RX_TRUNC_OFF: u32 = 1 << 26;
pub const RX_TRUNC_ON: u32 = 1 << 27;
pub const RX_IPV6_MOV: u16 = 1 << 9 | 1 << 7;
pub const TX_VLAN_TAG_ON: u32 = 1 << 25;
pub const TX_STFW_ENA: u32 = 1 << 30;
pub const TX_STFW_DIS: u32 = 1 << 31;
pub const TX_DYN_WM_ENA: u16 = 3;
pub const RX_GMF_FL_THR_DEF: u16 = 0x0a;
/// Umbral de casi vacío para tramas grandes: jumbo 0x80, normal 0x70.
pub const AE_THR_JUMBO: u32 = 0x80 << 16 | 0x70;
pub const GMC_RST_SET: u8 = 1 << 0;
pub const GMC_RST_CLR: u8 = 1 << 1;
pub const GMC_PAUSE_OFF: u8 = 1 << 2;
pub const GMC_PAUSE_ON: u8 = 1 << 3;
/// Saltarse MACsec y el reintento (Extreme y Supreme).
pub const GMC_BYP: u16 = 1 << 13 | 1 << 11 | 1 << 9;
pub const GPC_RST_SET: u8 = 1 << 0;
pub const GPC_RST_CLR: u8 = 1 << 1;
pub const GMLC_RST_SET: u8 = 1 << 0;
pub const GMLC_RST_CLR: u8 = 1 << 1;
/// Desborde del FIFO de recepción y falta de datos al enviar.
pub const GM_IS_RX_FF_OR: u8 = 1 << 1;
pub const GM_IS_TX_FF_UR: u8 = 1 << 3;

// GMAC.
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
pub const GM_MIB_FIN: usize = 0x025c;
pub const GM_GPCR_AU_SPD_DIS: u16 = 1 << 0;
pub const GM_GPCR_AU_FCT_DIS: u16 = 1 << 1;
pub const GM_GPCR_AU_DUP_DIS: u16 = 1 << 2;
pub const GM_GPCR_SPEED_100: u16 = 1 << 3;
pub const GM_GPCR_FC_RX_DIS: u16 = 1 << 4;
pub const GM_GPCR_DUP_FULL: u16 = 1 << 5;
pub const GM_GPCR_FL_PASS: u16 = 1 << 6;
pub const GM_GPCR_SPEED_1000: u16 = 1 << 7 | 1 << 3;
pub const GM_GPCR_RX_ENA: u16 = 1 << 11;
pub const GM_GPCR_TX_ENA: u16 = 1 << 12;
pub const GM_GPCR_FC_TX_DIS: u16 = 1 << 13;
pub const GM_TXCR_VALOR: u16 = 4 << 10;
pub const GM_RXCR_CRC_DIS: u16 = 1 << 13;
pub const GM_RXCR_MCF_ENA: u16 = 1 << 14;
pub const GM_RXCR_UCF_ENA: u16 = 1 << 15;
pub const GM_TX_PARAM_VALOR: u16 = 3 << 14 | 0x0b << 9 | 0x1c << 4 | 4;
pub const GM_NEW_FLOW_CTRL: u16 = 1 << 6;
pub const GM_SMOD_JUMBO: u16 = 1 << 8;
/// Ciegas 4 y tramas con VLAN; falta la separación, que va según la velocidad.
pub const GM_SMOD_BASE: u16 = 4 << 11 | 1 << 9;
pub const IPG_1000: u16 = 0x1e;
pub const IPG_10_100: u16 = 0x18;
pub const GM_PAR_MIB_CLR: u16 = 1 << 5;
pub const SMI_OCUPADO: u16 = 1 << 3;
pub const SMI_LEIDO: u16 = 1 << 4;
pub const SMI_LEER: u16 = 1 << 5;

// Estado de una recibida.
pub const GMR_FS_RX_OK: u32 = 1 << 8;
/// Desborde, CRC, fragmento, larga, MII, control malo, tamaño y charla.
pub const GMR_FS_ERRORES: u32 = 1 | 1 << 1 | 1 << 3 | 1 << 4 | 1 << 5 | 1 << 6 | 1 << 11 | 1 << 12;
pub const CSS_IPV4: u8 = 1 << 1;
pub const CSS_IPV6: u8 = 1 << 3;
pub const CSS_TCPUDP_OK: u8 = 1 << 7;

// Elementos de las listas.
pub const HW_OWNER: u8 = 1 << 7;
pub const OP_TCPLISW: u8 = 0x1f;
pub const OP_ADDR64: u8 = 0x21;
pub const OP_VLAN: u8 = 0x22;
pub const OP_LRGLEN: u8 = 0x24;
pub const OP_MSS: u8 = 0x28;
pub const OP_BUFFER: u8 = 0x40;
pub const OP_PACKET: u8 = 0x41;
pub const OP_LARGESEND: u8 = 0x43;
pub const OP_RXSTAT: u8 = 0x60;
pub const OP_RXVLAN: u8 = 0x62;
pub const OP_RXCHKS: u8 = 0x64;
pub const OP_RXCHKSVLAN: u8 = 0x66;
pub const OP_RSS_HASH: u8 = 0x65;
pub const OP_TXINDEXLE: u8 = 0x68;
pub const LE_UDPTCP: u8 = 1 << 0;
pub const LE_CALSUM: u8 = 1 << 1;
pub const LE_SUMA_PROPIA: u8 = 1 << 2 | 1 << 3 | 1 << 4;
pub const LE_INS_VLAN: u8 = 1 << 5;
pub const LE_EOP: u8 = 1 << 7;

// PHY Marvell.
pub const PHY_ID0: u8 = 0x02;
pub const PHY_PHY_CTRL: u8 = 0x10;
pub const PHY_PHY_STAT: u8 = 0x11;
pub const PHY_INT_MASK: u8 = 0x12;
pub const PHY_INT_STAT: u8 = 0x13;
pub const PHY_EXT_CTRL: u8 = 0x14;
pub const PHY_EXT_ADR: u8 = 0x16;
pub const PHY_FE_SPEC_2: u8 = 0x1c;
pub const PHY_PAGE_ADDR: u8 = 0x1d;
pub const PHY_PAGE_DATA: u8 = 0x1e;
pub const PHY_CT_DUP_MD: u16 = 1 << 8;
pub const PHY_CT_RE_CFG: u16 = 1 << 9;
pub const PHY_CT_PDOWN: u16 = 1 << 11;
pub const PHY_CT_ANE: u16 = 1 << 12;
pub const PHY_CT_RESET: u16 = 1 << 15;
/// `MAC_S` a 25 MHz y los campos de bajada de velocidad.
pub const PHY_EC_MASCARA: u16 = 3 << 10 | 3 << 8 | 7 << 4;
pub const PHY_EC_MAC_25: u16 = 7 << 4;
/// Yukon EC: tres intentos antes de bajar, y bajada habilitada.
pub const PHY_EC_DSC_EC: u16 = (2 << 9) & 0x0e00 | 1 << 8;
pub const PHY_EC_DSC_OTROS: u16 = 1 << 8;
pub const PHY_EC_10B_TE: u16 = 1 << 7;
pub const PHY_PC_MDIX_MSK: u16 = 3 << 5;
pub const PHY_PC_MDIX_AUTO: u16 = 3 << 5;
pub const PHY_PC_EN_DET_MSK: u16 = 3 << 8;
pub const PHY_PC_DSC_MSK: u16 = 7 << 12;
pub const PHY_PC_DSC_VALOR: u16 = 2 << 12 | 1 << 11;
pub const PHY_PC_LIP_NP: u16 = 1 << 12;
pub const PHY_PC_FE_QUITAR: u16 = 1 << 14 | 1 << 9;
pub const PHY_PC_POW_D_ENA: u16 = 1 << 2;
pub const PHY_MAC_GMIF_PUP: u16 = 1 << 3;
pub const PHY_MAC_MD_MSK: u16 = 7 << 7;
pub const PHY_MAC_MD_1000BX: u16 = 7 << 7;
pub const PHY_FIB_SIGD_POL: u16 = 1 << 9;
pub const PHY_FESC_SEL_CL_A: u16 = 1;
pub const PHY_IS_AN_COMPL: u16 = 1 << 11;
pub const PHY_IS_NORMAL: u16 = 1 << 14 | 1 << 10;
pub const PHY_PS_PAUSAS: u16 = 1 << 2 | 1 << 3;
pub const PHY_PS_LINK_UP: u16 = 1 << 10;
pub const PHY_PS_RESUELTO: u16 = 1 << 11;
pub const PHY_PS_FULL: u16 = 1 << 13;

// Modelos.
pub const YUKON_XL: u8 = 0xb3;
pub const YUKON_EC_U: u8 = 0xb4;
pub const YUKON_EX: u8 = 0xb5;
pub const YUKON_EC: u8 = 0xb6;
pub const YUKON_FE: u8 = 0xb7;
pub const YUKON_FE_P: u8 = 0xb8;
pub const YUKON_SUPR: u8 = 0xb9;
pub const YUKON_UL_2: u8 = 0xba;
pub const YUKON_OPT: u8 = 0xbc;
pub const YUKON_PRM: u8 = 0xbd;
pub const YUKON_OP_2: u8 = 0xbe;
