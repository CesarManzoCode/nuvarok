//! Registros de la generación connac1. El MT7663 tiene los mismos bloques que el
//! MT7615 en otras direcciones; por USB y SDIO se le habla con las del chip.

/// Dónde está cada bloque.
#[derive(Clone, Copy)]
pub struct Mapa {
    pub es_7663: bool,
    /// Identidad del chip.
    pub hw: u32,
    pub arb: u32,
    pub cfg: u32,
    pub agg: u32,
    pub tmac: u32,
    pub rmac: u32,
    pub wf_dma: u32,
    pub pf: u32,
    pub wtbl_on: u32,
    pub wtbl_off: u32,
    pub mib: u32,
    /// La memoria de fábrica.
    pub efuse: u32,
    /// La tabla de estaciones y el estado del firmware del MT7663.
    pub wtbl: u32,
    pub conn_on_misc: u32,
}

pub const MAPA_7615: Mapa = Mapa {
    es_7663: false,
    hw: 0x1000,
    arb: 0x2_0c00,
    cfg: 0x2_0200,
    agg: 0x2_0a00,
    tmac: 0x2_1000,
    rmac: 0x2_1200,
    wf_dma: 0x2_1800,
    pf: 0x2_2000,
    wtbl_on: 0x2_3000,
    wtbl_off: 0x2_3400,
    mib: 0x2_4800,
    efuse: 0x8107_0000,
    wtbl: 0x3_0000,
    conn_on_misc: 0xc_1140,
};

pub const MAPA_7663: Mapa = Mapa {
    es_7663: true,
    hw: 0x2000,
    arb: 0x2_0c00,
    cfg: 0x2_0000,
    agg: 0x2_2000,
    tmac: 0x2_4000,
    rmac: 0x2_5000,
    wf_dma: 0x2_7000,
    pf: 0x2_8000,
    wtbl_on: 0x2_9000,
    wtbl_off: 0x2_9800,
    mib: 0x2_d000,
    efuse: 0x7801_1000,
    wtbl: 0x3_0000,
    conn_on_misc: 0xc_1140,
};

/// El MT7663 por USB y SDIO: sin ventanas, las direcciones del chip.
pub const MAPA_7663_USB: Mapa = Mapa {
    es_7663: true,
    hw: 0x8000_0000,
    arb: 0x820f_3000,
    cfg: 0x820f_0000,
    agg: 0x820f_2000,
    tmac: 0x820f_4000,
    rmac: 0x820f_5000,
    wf_dma: 0x820f_7000,
    pf: 0x820f_8000,
    wtbl_on: 0x820f_9000,
    wtbl_off: 0x820f_9800,
    mib: 0x820f_d000,
    efuse: 0x7801_1000,
    wtbl: 0x820e_0000,
    conn_on_misc: 0x8102_1140,
};

pub const HW_REV: u32 = 0x000;
pub const HW_CHIPID: u32 = 0x008;
pub const HW_STRAP: u32 = 0x010;
pub const STRAP_TRES_CADENAS: u32 = 1 << 24;

/// Estado del firmware: el MT7615 en TOP_MISC2 (bits 2:0) y el MT7663 en
/// CONN_ON_MISC.
pub const TOP_MISC2: u32 = 0x1134;
pub const FW_ESTADO: u32 = 7;
pub const FW_DESCARGA: u32 = 1;
pub const FW_LISTO: u32 = 7;
pub const FW_N9_LISTO: u32 = 1 << 2;

/// Quién tiene el chip.
pub const LPCR_HOST: u32 = 0x41f0;
pub const LPCR_CONN: u32 = 0x7000;
pub const LPCR_FW_OWN: u32 = 1 << 0;
pub const LPCR_DRV_OWN: u32 = 1 << 1;
pub const TIMBRE_PCIE: u32 = 0xf_1484;
pub const PCIE_IRQ: u32 = 0xf_0188;
/// El MT7663 pide reiniciar su unidad de reinicios antes del DMA.
pub const CIRQ_SEL4: u32 = 0xc_0010;

// --- WPDMA (PCIe) -----------------------------------------------------------------

pub const HIF_RST: u32 = 0x4100;
pub const PDMA_SLP_PROT: u32 = 0x4154;
pub const PDMA_SLP_PROT_EN: u32 = 1 << 0;
pub const PDMA_SLP_PROT_RDY: u32 = 1 << 16;
pub const INT_SOURCE: u32 = 0x4200;
pub const INT_MASK: u32 = 0x4204;
pub const INT_RX: u32 = 3;
pub const INT_TX: u32 = 0xffff << 4;
pub const INT_MCU_7615: u32 = 1 << 30;
pub const INT_MCU_7663: u32 = 1 << 29;
pub const MCU_CMD: u32 = 0x4234;
pub const MCU_CMD_ERRORES: u32 = 0x3e | 0x1f << 24;
pub const MCU2HOST_STATUS: u32 = 0x41f0;
pub const MCU2HOST_ENABLE: u32 = 0x41f4;
pub const MCU_ERRORES_7663: u32 = 0x3c;
pub const GLO_CFG: u32 = 0x4208;
pub const GLO_TX_EN: u32 = 1 << 0;
pub const GLO_TX_BUSY: u32 = 1 << 1;
pub const GLO_RX_EN: u32 = 1 << 2;
pub const GLO_RX_BUSY: u32 = 1 << 3;
pub const GLO_RAFAGA: u32 = 3 << 4;
pub const GLO_ESCRITURA_HECHA: u32 = 1 << 6;
pub const GLO_BT_BIT0: u32 = 1 << 9;
pub const GLO_SIN_PLANIFICADOR: u32 = 1 << 9;
pub const GLO_MULTI_DMA: u32 = 3 << 10;
pub const GLO_LITTLE_ENDIAN: u32 = 1 << 12;
pub const GLO_BT_BIT21: u32 = 1 << 22;
pub const GLO_SW_RESET: u32 = 1 << 24;
pub const GLO_PRIMERA_FICHA: u32 = 1 << 26;
pub const GLO_SIN_INFO: u32 = 1 << 28;
pub const RST_IDX: u32 = 0x420c;
pub const DELAY_INT: u32 = 0x4210;
pub const ANILLO_TX: u32 = 0x4300;
pub const ANILLO_RX: u32 = 0x4400;
pub const GLO_CFG1: u32 = 0x4500;
pub const TX_PRE_CFG: u32 = 0x4510;
pub const RX_PRE_CFG: u32 = 0x4520;
pub const ABT_CFG: u32 = 0x4530;
pub const ABT_CFG1: u32 = 0x4534;

/// El reparto de colas del DMA del MT7663.
pub const SHDL: u32 = 0x6000;
pub const SHDL_OPTIONAL: u32 = 0x008;
pub const SHDL_REFILL: u32 = 0x010;
pub const SHDL_PKT_MAX: u32 = 0x01c;
pub const SHDL_GRUPO: u32 = 0x020;
pub const SHDL_SET0: u32 = 0x0b0;
pub const SHDL_SET1: u32 = 0x0b4;
pub const SHDL_Q_MAP: u32 = 0x0d0;

// --- MAC (desplazamientos dentro de su bloque) ------------------------------------

pub const CFG_CCR: u32 = 0x000;
pub const CCR_BANDA0: u32 = 1 << 24 | 1 << 30;
pub const CCR_BANDA1: u32 = 1 << 25 | 1 << 31;
pub const AGG_ARCR: u32 = 0x010;
pub const AGG_ARUCR: u32 = 0x018;
pub const AGG_ARDCR: u32 = 0x01c;
pub const AGG_ACR: u32 = 0x070;
pub const AGG_SCR: u32 = 0x0fc;
pub const ARB_SCR: u32 = 0x080;
pub const ARB_TX0_RX0: u32 = 1 << 8 | 1 << 9;
pub const TMAC_CDTR: u32 = 0x090;
pub const TMAC_ODTR: u32 = 0x094;
pub const TMAC_TRCR0: u32 = 0x09c;
pub const TMAC_ICR0: u32 = 0x0a4;
pub const TMAC_CTCR0: u32 = 0x0f4;
pub const RFCR: u32 = 0x000;
pub const RFCR1: u32 = 0x004;
pub const RFCR_STBC_MULTI: u32 = 1 << 0;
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
/// Las tramas de control que además filtra RFCR1: ACK, sondeos BF, BA, CF.
pub const RFCR1_CONTROL: u32 = 1 << 4 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8;
pub const DMA_DCR0: u32 = 0x000;
pub const DMA_RCFR0: u32 = 0x070;
pub const RCFR0_MCU_GESTION: u32 = 1 << 2 | 1 << 3 | 1 << 4 | 1 << 21;
pub const RCFR0_TDLS: u32 = 1 << 19;
pub const PF_PFCR: u32 = 0x000;
pub const MIB_SCR0: u32 = 0x000;

// --- WTBL -------------------------------------------------------------------------

/// La tabla de estaciones: 256 bytes por fila, desde `Mapa::wtbl`.
pub const WTBL_FILA: u32 = 256;
pub const W0_INDICE_CLAVE: u32 = 3 << 23;
pub const W0_CLAVE_RX: u32 = 1 << 26;
pub const W2_TIPO_CLAVE: u32 = 0xf << 4;
/// La clave: 32 bytes desde la palabra 30.
pub const WTBL_CLAVE: u32 = 30 * 4;
pub const WTBL_RICR0: u32 = 0x010;
pub const WTBL_RICR1: u32 = 0x014;
pub const WTBL_UPDATE: u32 = 0x030;
/// La ficha de las tasas de una fila: cuatro palabras, desde `WTBL_ON`.
pub const WTBL_RIUCR0: u32 = 0x020;
/// W5: desde qué puesto se baja a 20 MHz (7:5), el ancho (13:12) y las cuentas
/// (31:23). W27: el ancho de las de control (6:5).
pub const W5_CUENTAS_Y_ANCHO: u32 = 0xff80_30e0;
pub const UPDATE_TASAS: u32 = 1 << 13;
pub const UPDATE_CUENTA: u32 = 1 << 14;
pub const UPDATE_RXINFO: u32 = 1 << 11;
pub const UPDATE_AIRE: u32 = 1 << 12;
pub const UPDATE_OCUPADO: u32 = 1 << 31;

// --- Memoria de fábrica -----------------------------------------------------------

pub const EFUSE_BASE_CTRL: u32 = 0x000;
pub const EFUSE_VACIA: u32 = 1 << 30;
pub const EFUSE_CTRL: u32 = 0x008;
pub const EFUSE_AOUT: u32 = 0x3f;
pub const EFUSE_MODE: u32 = 3 << 6;
pub const EFUSE_AIN: u32 = 0x3ff << 16;
pub const EFUSE_VALIDA: u32 = 1 << 29;
pub const EFUSE_LEER: u32 = 1 << 30;
pub const EFUSE_RDATA: u32 = 0x030;

// --- MT7663 por USB y SDIO --------------------------------------------------------

/// El reparto de colas visto por el chip y sus registros propios de USB.
pub const SHDL_USB: u32 = 0x5000_a000;
pub const SHDL_PAGINA: u32 = 0x00c;
pub const HIF_RST_USB: u32 = 0x5000_0100;
pub const HIF_LOGICA: u32 = 1 << 4;
pub const UDMA_TX_QSEL: u32 = 0x7c00_0008;
pub const UDMA_FW_DL_EN: u32 = 1 << 3;
pub const UDMA_WLCFG_1: u32 = 0x7c00_000c;
pub const UDMA_WLCFG_0: u32 = 0x7c00_0018;
pub const WL_RX_AGG_TO_LMT: u32 = 0xffff;
pub const WL_TX_TMOUT_FUNC_EN: u32 = 1 << 16;
pub const WL_RX_MPSZ_PAD0: u32 = 1 << 18;
pub const WL_RX_FLUSH: u32 = 1 << 19;
pub const WL_TICK_1US_EN: u32 = 1 << 20;
pub const WL_RX_AGG_EN: u32 = 1 << 21;
pub const WL_RX_EN: u32 = 1 << 22;
pub const WL_TX_EN: u32 = 1 << 23;
/// El bit que dice que el chip está encendido (en `conn_on_misc`).
pub const FW_ENCENDIDO: u32 = 1 << 1;
/// El reparto de páginas, para el SDIO.
pub const PLE_HIF0: u32 = 0x8206_0110;
pub const PSE_HIF0: u32 = 0x8206_8110;
pub const PSE_HIF1: u32 = 0x8206_8118;
pub const PP_TXDWCNT: u32 = 0x8206_c000;
