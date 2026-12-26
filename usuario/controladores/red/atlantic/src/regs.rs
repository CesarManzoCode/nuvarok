//! Registros de los AQtion. Fuentes: investigación I-080.

pub const FW_SOFTRESET: usize = 0x0000;
pub const SOFTRESET_DIS: u32 = 1 << 14;
pub const SOFTRESET_RESET: u32 = 1 << 15;
pub const FW_VERSION: usize = 0x0018;
pub const HW_REVISION: usize = 0x001c;
pub const FPGA_VERSION: usize = 0x00f4;
pub const NVR_INTERFACE1: usize = 0x0100;
pub const FW_MBOX_CMD: usize = 0x0200;
pub const MBOX_LEER: u32 = 0x8000;
pub const MBOX_ESCRIBIR: u32 = 0xc000;
pub const MBOX_OCUPADO: u32 = 0x100;
pub const FW_MBOX_ADDR: usize = 0x0208;
pub const FW_MBOX_VAL: usize = 0x020c;
/// Ventana de escritura de la revisión B1.
pub const B1_DATO: usize = 0x0328;
pub const B1_ORDEN: usize = 0x032c;
pub const B1_AREA_CONFIG: u32 = 0x8000_0000;
pub const MPI_RPC_DIR: usize = 0x0334;
pub const RPC_CONTROL: usize = 0x0338;
pub const RPC_ESTADO: usize = 0x033c;
pub const MBOX_DIR: usize = 0x0360;
pub const FW1X_INIT1: usize = 0x0364;
pub const FW1X_INIT2: usize = 0x0370;
pub const FW1X_EFUSE: usize = 0x0374;
pub const FW2X_EFUSE: usize = 0x0364;
/// Control y estado del firmware (64 bits en 2.x y 3.x).
pub const MPI_CONTROL: usize = 0x0368;
pub const MPI_CONTROL_ALTO: usize = 0x036c;
pub const FW1X_ESTADO: usize = 0x036c;
pub const FW2X_ESTADO: usize = 0x0370;
pub const FW2X_ESTADO_ALTO: usize = 0x0374;
pub const FW_BOOT_EXIT: usize = 0x0388;
pub const CPU_SEM0: usize = 0x03a0;
pub const SEM_RAM: usize = 0x03a8;
pub const SEM_ART: usize = 0x03ac;
pub const GLB_CTL2: usize = 0x0404;
pub const GENERAL_PROVISIONING9: usize = 0x0520;
pub const NVR_PROVISIONING2: usize = 0x0534;
pub const DAISY_CHAIN: usize = 0x0704;
pub const PCI_CONTROL6: usize = 0x1014;
pub const MBOXIF_POWER_GATING: usize = 0x32a8;
pub const FW_MPI_RESETCTRL: usize = 0x4000;
pub const RESET_DIS: u32 = 1 << 29;

pub const INTR_STATUS: usize = 0x2000;
pub const INTR_STATUS_CLR: usize = 0x2050;
pub const INTR_MASK: usize = 0x2060;
pub const INTR_MASK_CLR: usize = 0x2070;
pub const INTR_AUTOMASK: usize = 0x2090;
pub const fn irq_map(cola: usize) -> usize {
    0x2100 + (cola / 2) * 4
}
pub const GEN_INTR_MAP0: usize = 0x2180;
pub const GEN_INTR_MAP3: usize = 0x218c;
pub const INTR_CTRL: usize = 0x2300;
pub const INTR_CTRL_MODO: u32 = 3;
pub const INTR_CTRL_MULTIVEC: u32 = 1 << 2;
pub const INTR_CTRL_RESET_DIS: u32 = 1 << 29;
pub const INTR_CTRL_RESET: u32 = 1 << 31;
pub const IRQ_ENLACE_UNICA: u32 = 31;

pub const RX_SYSCONTROL: usize = 0x5000;
pub const RX_TCP_RSS_HASH: usize = 0x5040;
pub const L2BC_TAG: usize = 0x50f0;
pub const L2BC: usize = 0x5100;
pub const L2BC_EN: u32 = 1 << 0;
pub const L2BC_PROMISC: u32 = 1 << 3;
pub const RPF_NEW_CTRL: usize = 0x5104;
pub const fn uc_bajo(i: usize) -> usize {
    0x5110 + i * 8
}
pub const fn uc_alto(i: usize) -> usize {
    0x5114 + i * 8
}
pub const UC_EN: u32 = 1 << 31;
pub const FILTROS_MAC: usize = 34;
pub const fn mcast(i: usize) -> usize {
    0x5250 + i * 4
}
pub const MCAST_EN: u32 = 1 << 31;
pub const MCAST_MASCARA: usize = 0x5270;
pub const MCAST_TODOS: u32 = 1 << 14;
pub const VLAN_MODO: usize = 0x5280;
pub const VLAN_TPID: usize = 0x5284;
pub const fn etype_filtro(i: usize) -> usize {
    0x5300 + i * 4
}
pub const RSS_CONTROL1: usize = 0x54c0;
pub const TC_UPT: usize = 0x54c4;
pub const REDIR2: usize = 0x54c8;
pub const RSS_CLAVE_DIR: usize = 0x54d0;
pub const RSS_CLAVE_DATO: usize = 0x54d4;
pub const RSS_REDIR_DIR: usize = 0x54e0;
pub const RSS_REDIR_DATO: usize = 0x54e4;
pub const RPO_SUMA: usize = 0x5580;
pub const RPB_RX: usize = 0x5700;
pub const RPB_RX_EN: u32 = 1 << 0;
pub const RXB_TAM: usize = 0x5710;
pub const RXB_XOFF: usize = 0x5714;
pub const fn rx_q_tc(i: usize) -> usize {
    0x5900 + i * 4
}
pub const RX_DESC_CACHE: usize = 0x5a00;
pub const RX_WRWB: usize = 0x5a30;
pub const fn rx_moderacion(q: usize) -> usize {
    0x5a40 + q * 4
}
pub const fn rx_anillo(q: usize, r: usize) -> usize {
    0x5b00 + q * 0x20 + r
}
pub const fn rx_dcad(q: usize) -> usize {
    0x6100 + q * 4
}
pub const RX_DCA: usize = 0x6180;
pub const fn rss_redir2(tc: usize, i: usize) -> usize {
    0x6200 + 0x100 * (tc >> 2) + i * 4
}
pub const DMA_RX_TRAMAS: usize = 0x6800;
pub const DMA_RX_BYTES: usize = 0x6808;
pub const DMA_RX_PERDIDAS: usize = 0x6818;
pub const REC_TAB: usize = 0x6ff0;

pub const TX_SYSCONTROL: usize = 0x7000;
pub const TPO2: usize = 0x7040;
pub const DATA_TC_ARB: usize = 0x7100;
pub const DATA_TCT: usize = 0x7110;
pub const DESC_TC_ARB: usize = 0x7200;
pub const DESC_TCT: usize = 0x7210;
pub const DESC_VM_ARB: usize = 0x7300;
pub const DESC_RATE: usize = 0x7310;
pub const TPO_SUMA: usize = 0x7800;
pub const LSO_FLAG1: usize = 0x7820;
pub const LSO_FLAG2: usize = 0x7824;
pub const TPB_TX: usize = 0x7900;
pub const TPB_TX_EN: u32 = 1 << 0;
pub const TXB_TAM: usize = 0x7910;
pub const TXB_UMBRAL: usize = 0x7914;
pub const fn tx_q_tc(i: usize) -> usize {
    0x799c + i * 4
}
pub const LAUNCHTIME: usize = 0x7a1c;
pub const TX_DMA_LIMITE: usize = 0x7b20;
pub const TX_WRWB: usize = 0x7b40;
pub const fn tx_anillo(q: usize, r: usize) -> usize {
    0x7c00 + q * 0x40 + r
}
pub const fn tx2_moderacion(q: usize) -> usize {
    0x7c28 + q * 0x40
}
pub const fn tdm_dcad(q: usize) -> usize {
    0x8400 + q * 4
}
pub const TDM_DCA: usize = 0x8480;
pub const DMA_TX_TRAMAS: usize = 0x8800;
pub const DMA_TX_BYTES: usize = 0x8808;
pub const fn tx_moderacion(q: usize) -> usize {
    0x8980 + q * 4
}

// Desplazamientos dentro del bloque de un anillo.
pub const BASE_BAJA: usize = 0x00;
pub const BASE_ALTA: usize = 0x04;
pub const ANILLO_CTRL: usize = 0x08;
pub const CABEZA: usize = 0x0c;
pub const COLA: usize = 0x10;
pub const BUF_TAM: usize = 0x18;
pub const WRWB_UMBRAL: usize = 0x18;
pub const RX_ANILLO_EN: u32 = 1 << 31;
pub const RX_ANILLO_VLAN: u32 = 1 << 29;
pub const RX_ANILLO_PARTIR: u32 = 1 << 28;
pub const RX_ANILLO_LARGO: u32 = 0x3ff << 3;
pub const TX_ANILLO_EN: u32 = 1 << 31;
pub const TX_ANILLO_LARGO: u32 = 0x0ff8;

// Descriptores.
pub const TXD_DATOS: u32 = 1;
pub const TXD_CONTEXTO: u32 = 2;
pub const TXD_EOP: u32 = 1 << 21;
pub const TXD_VLAN: u32 = 1 << 22;
pub const TXD_FCS: u32 = 1 << 23;
pub const TXD_SUMA_IP: u32 = 1 << 24;
pub const TXD_SUMA_L4: u32 = 1 << 25;
pub const TXD_LSO: u32 = 1 << 26;
pub const TXD_WB: u32 = 1 << 27;
pub const TXC_IPV6: u32 = 1 << 21;
pub const TXC_TCP: u32 = 1 << 22;
pub const TXD2_CONTEXTO: u32 = 1 << 13;
pub const RXD_VLAN: u32 = 1 << 9 | 1 << 10;
pub const RXD_ERROR_DMA: u32 = 1 << 12;
pub const RXD_SUMA_IP: u32 = 1 << 19;
pub const RXD_SUMA_L4: u32 = 1 << 20;
pub const RXS_LISTO: u16 = 1 << 0;
pub const RXS_EOP: u16 = 1 << 1;
pub const RXS_ERROR_MAC: u16 = 1 << 2;
pub const RXS_IP_MAL: u16 = 1 << 3;
pub const RXS_L4_BIEN: u16 = 1 << 5;

// Segunda generación.
pub const A2_HOST_FIN_W: usize = 0x0e00;
pub const A2_HOST_FIN_R: usize = 0x0e04;
pub const A2_HOST_REQ: usize = 0x0f00;
pub const A2_HOST_REQ_CLR: usize = 0x0f08;
pub const A2_BOOT: usize = 0x3040;
pub const A2_BOOT_EMPEZO: u32 = 1 << 24;
pub const A2_BOOT_FALLO: u32 = 1 << 29;
pub const A2_BOOT_LISTO: u32 = 1 << 31;
pub const A2_IN_MTU: usize = 0x12000;
pub const A2_IN_MAC: usize = 0x12008;
pub const A2_IN_LINK_CONTROL: usize = 0x12010;
pub const A2_MODO_ACTIVO: u32 = 1;
pub const A2_MODO_DORMIDO: u32 = 2;
pub const A2_MODO_APAGADO: u32 = 4;
pub const A2_IN_LINK_OPTIONS: usize = 0x12018;
pub const A2_IN_WOL: usize = 0x12028;
pub const A2_IN_POLITICA: usize = 0x12a58;
pub const A2_OUT_TRANSACCION: usize = 0x13000;
pub const A2_OUT_VERSION: usize = 0x13004;
pub const A2_OUT_ENLACE: usize = 0x13014;
pub const A2_OUT_FILTROS3: usize = 0x13774 + 8;
pub const fn art(i: usize, r: usize) -> usize {
    0x14000 + i * 0x10 + r
}
pub const ART_PCP_A_TC: usize = 56;
