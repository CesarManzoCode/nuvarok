//! Registros del MT7603. Las direcciones desde 0x100000 pasan por la ventana móvil.

pub const HW_REV: u32 = 0x1000;
pub const HW_CHIPID: u32 = 0x1008;
pub const TOP_MISC2: u32 = 0x1134;
pub const REMAP_1: u32 = 0x2500;
pub const REMAP_2: u32 = 0x2504;

pub const INT_SOURCE: u32 = 0x4200;
pub const INT_MASK: u32 = 0x4204;
pub const DELAY_INT: u32 = 0x4210;
pub const INT_RX: u32 = 0x3;
pub const INT_TX: u32 = 0xfffff0;
pub const INT_MAC3: u32 = 1 << 27;
pub const GLO_CFG: u32 = 0x4208;
pub const GLO_TX_EN: u32 = 1 << 0;
pub const GLO_TX_BUSY: u32 = 1 << 1;
pub const GLO_RX_EN: u32 = 1 << 2;
pub const GLO_RX_BUSY: u32 = 1 << 3;
pub const GLO_RAFAGA: u32 = 3 << 4;
pub const GLO_ESCRITURA_HECHA: u32 = 1 << 6;
pub const GLO_REINICIO: u32 = 1 << 24;
pub const GLO_FORZAR_EOF: u32 = 1 << 25;
pub const RST_IDX: u32 = 0x420c;
pub const ANILLO_TX: u32 = 0x4300;
pub const ANILLO_RX: u32 = 0x4400;

// Planificador de páginas (PSE y HIF).
pub const PSE_FC_P0: u32 = 0x8120;
pub const PSE_FRP: u32 = 0x8138;
pub const PSE_RTA: u32 = 0x8194;
pub const PSE_RTA_ESCRIBIR: u32 = 1 << 16;
pub const PSE_RTA_OCUPADO: u32 = 1 << 31;
pub const TXTIME_THRESH: u32 = 0x4500;
pub const PAGE_COUNT: u32 = 0x4540;
pub const COLA_PRIORIDAD_1: u32 = 0x4580;
pub const COLA_PRIORIDAD_2: u32 = 0x4584;
pub const SCH_1: u32 = 0x4588;
pub const SCH_2: u32 = 0x458c;
pub const SCH_4: u32 = 0x4594;
pub const SCH_4_FORCE_QID: u32 = 0x1f;
pub const SCH_4_BYPASS: u32 = 1 << 5;
pub const SCH_4_RESET: u32 = 1 << 8;
pub const GROUP_THRESH: u32 = 0x4598;
pub const BMAP_0: u32 = 0x45b0;
pub const BMAP_1: u32 = 0x45b4;
pub const ALTA_PRIORIDAD_1: u32 = 0x45bc;
pub const ALTA_PRIORIDAD_2: u32 = 0x45c0;
pub const MASCARA_PRIORIDAD: u32 = 0x45c4;
pub const RSV_MAX_THRESH: u32 = 0x45c8;

// PHY.
pub const AGC0: u32 = 0x1_0500;
pub const AGC3: u32 = 0x1_050c;
pub const AGC1_0: u32 = 0x1_1500;
pub const AGC1_3: u32 = 0x1_150c;
pub const RXTD6: u32 = 0x1_0618;
pub const RXTD8: u32 = 0x1_0620;
pub const RXTD13: u32 = 0x1_0634;
pub const PHYCTRL2: u32 = 0x1_4108;
pub const PHYCTRL_STAT_PD: u32 = 0x1_410c;
pub const PHYCTRL_STAT_MDRDY: u32 = 0x1_4120;

// Agregación.
pub const AGG_ARCR: u32 = 0x2_1210;
pub const AGG_ARUCR: u32 = 0x2_1214;
pub const AGG_ARDCR: u32 = 0x2_1218;
pub const AGG_LIMIT: u32 = 0x2_1240;
pub const AGG_LIMIT_1: u32 = 0x2_1244;
pub const AGG_BA_SIZE_0: u32 = 0x2_1248;
pub const AGG_BA_SIZE_1: u32 = 0x2_124c;
pub const AGG_PCR: u32 = 0x2_1250;
pub const AGG_PCR_RTS: u32 = 0x2_1254;
pub const AGG_CONTROL: u32 = 0x2_1270;
pub const AGG_CFEND: u32 = 0xfff0;
pub const AGG_BWCR: u32 = 0x2_12ec;
pub const AGG_RETRY: u32 = 0x2_12f4;

// Árbitro.
pub const WMM_AIFSN: u32 = 0x2_1420;
pub const WMM_CWMAX: u32 = 0x2_1428;
pub const WMM_CWMIN: u32 = 0x2_1440;
pub const ARB_RQCR: u32 = 0x2_1470;
pub const ARB_SCR: u32 = 0x2_1480;
pub const ARB_SCR_TX_NO: u32 = 1 << 8;
pub const ARB_SCR_RX_NO: u32 = 1 << 9;
pub const ARB_SCR_TBTT_BCN: u32 = 1 << 30;
pub const ARB_SCR_TBTT_BCAST: u32 = 1 << 31;
pub const ARB_TX_START_0: u32 = 0x2_1500;
pub const ARB_TX_FLUSH_0: u32 = 0x2_1508;
pub const ARB_TX_STOP_0: u32 = 0x2_1510;
pub const ARB_BCN_START: u32 = 0x2_1518;
pub const ARB_CAB_START: u32 = 0x2_1520;
pub const ARB_CAB_FLUSH: u32 = 0x2_1524;
pub const ARB_CAB_COUNT: u32 = 0x2_1528;
pub const TX_ABORT: u32 = 0x2_1534;

// MAC de envío.
pub const TMAC_TCR: u32 = 0x2_1600;
pub const WMM_TXOP: u32 = 0x2_1610;
pub const TIMEOUT_CCK: u32 = 0x2_1690;
pub const TIMEOUT_OFDM: u32 = 0x2_1694;
pub const TXREQ: u32 = 0x2_169c;
pub const RXREQ: u32 = 0x2_16a0;
pub const IFS: u32 = 0x2_16a4;
pub const TMAC_PCR: u32 = 0x2_16b4;

// MAC de recepción.
pub const RFCR: u32 = 0x2_1800;
pub const RFCR_FCSFAIL: u32 = 1 << 1;
pub const RFCR_PROBEREQ: u32 = 1 << 4;
pub const RFCR_MCAST: u32 = 1 << 5;
pub const RFCR_BCAST: u32 = 1 << 6;
pub const RFCR_MCAST_FILTRADAS: u32 = 1 << 7;
pub const RFCR_A3_MAC: u32 = 1 << 8;
pub const RFCR_A3_BSSID: u32 = 1 << 9;
pub const RFCR_A2_BSSID: u32 = 1 << 10;
pub const RFCR_OTRA_BALIZA: u32 = 1 << 11;
pub const RFCR_REPORTE: u32 = 1 << 12;
pub const RFCR_CTL_RSV: u32 = 1 << 13;
pub const RFCR_CTS: u32 = 1 << 14;
pub const RFCR_RTS: u32 = 1 << 15;
pub const RFCR_DUPLICADA: u32 = 1 << 16;
pub const RFCR_OTRO_BSS: u32 = 1 << 17;
pub const RFCR_OTRA_UC: u32 = 1 << 18;
pub const RFCR_OTRO_TIM: u32 = 1 << 19;
pub const RFCR_NDPA: u32 = 1 << 20;
pub const RFCR_CTL_NO_PEDIDO: u32 = 1 << 21;
pub const RFCR_STBC_MULTI: u32 = 1 << 0;
pub const BSSID0: u32 = 0x2_1804;
pub const MAC_ADDR0: u32 = 0x2_1824;
pub const VALIDA: u32 = 1 << 16;
pub const BA_CONTROL_0: u32 = 0x2_1868;
pub const BA_CONTROL_1: u32 = 0x2_186c;
pub const BA_REINICIO: u32 = 1 << 22;
pub const RMACDR: u32 = 0x2_1878;
pub const RMCR: u32 = 0x2_1880;
pub const CH_FREQ: u32 = 0x2_1890;
pub const MAXMINLEN: u32 = 0x2_1898;
pub const RFCR1: u32 = 0x2_18a4;
pub const TMR_PA: u32 = 0x2_18e0;

pub const SEC_SCR: u32 = 0x2_1a04;
pub const DCR0: u32 = 0x2_1c00;
pub const DCR1: u32 = 0x2_1c04;
pub const FQCR0: u32 = 0x2_1c08;
pub const FQCR0_MODO: u32 = 1 << 29;
pub const FQCR0_OCUPADO: u32 = 1 << 31;
pub const RCFR0: u32 = 0x2_1c70;
pub const VCFR0: u32 = 0x2_1c7c;
pub const TCFR0: u32 = 0x2_1c80;
pub const TCFR1: u32 = 0x2_1c84;
pub const TMCFR0: u32 = 0x2_1c88;

pub const WTBL_UPDATE: u32 = 0x2_3000;
pub const WTBL_RMVTCR: u32 = 0x2_3008;
pub const WTBL_UPDATE_WTBL2: u32 = 1 << 11;
pub const WTBL_UPDATE_ADM: u32 = 1 << 12;
pub const WTBL_UPDATE_TX: u32 = 1 << 14;
pub const WTBL_UPDATE_RX: u32 = 1 << 15;
pub const WTBL_UPDATE_OCUPADO: u32 = 1 << 16;

pub const LPON_T0CR: u32 = 0x2_4010;
pub const LPON_BTEIR: u32 = 0x2_4020;
pub const PRE_TBTT: u32 = 0x2_4030;
pub const TBTT: u32 = 0x2_4034;
pub const TBTT_TIMER_CFG: u32 = 0x2_405c;
pub const LPON_SBTOR: u32 = 0x2_40a0;
pub const SBTOR_SUB_BSS: u32 = 1 << 29;
pub const HW_INT_STATUS_3: u32 = 0x2_4454;
pub const HW_INT_MASK_3: u32 = 0x2_4458;
pub const HW_INT3_TBTT0: u32 = 1 << 15;
pub const HW_INT3_PRE_TBTT0: u32 = 1 << 31;

pub const WTBL1: u32 = 0x2_8000;
pub const WTBL1_OR: u32 = 0x2_a300;
pub const WTBL1_OR_PSM: u32 = 1 << 31;
/// WTBL2 a 4: por la ventana 1 (0x40000), apuntada a la memoria del PSE.
pub const WTBL2: u32 = 0x4_0000;
pub const PSE_WTBL2: u32 = 0xa500_0000;

pub const MIB_CTL: u32 = 0x2_c000;
pub const MIB_STAT_CCA: u32 = 0x2_c02c;

pub const CLIENT: u32 = 0x800c_0000;
pub const CLIENT_TMAC_TEMPLATE: u32 = CLIENT + 0x40;
pub const CLIENT_RXINF: u32 = CLIENT + 0x68;
pub const CLIENT_RESET_TX: u32 = CLIENT + 0x70;
pub const EFUSE: u32 = 0x8107_0000;
pub const ROM_ARRANQUE: u32 = 0x5001_2498;
