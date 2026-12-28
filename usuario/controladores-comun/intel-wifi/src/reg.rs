//! Registros del wifi Intel: los del BAR 0 (CSR, FH, HBUS) y los periféricos
//! que se alcanzan por la ventana HBUS (`prph`). Cotejados en I-093.

/// Un campo: su valor corrido hasta donde empieza la máscara.
pub const fn campo(mascara: u32, valor: u32) -> u32 {
    (valor << mascara.trailing_zeros()) & mascara
}

/// El valor de un campo.
pub const fn de_campo(mascara: u32, registro: u32) -> u32 {
    (registro & mascara) >> mascara.trailing_zeros()
}

// Control y estado (CSR).
pub const HW_IF_CONFIG: usize = 0x000;
pub const INT_COALESCING: usize = 0x004;
pub const INT_PERIODIC: usize = 0x005;
pub const INT: usize = 0x008;
pub const INT_MASK: usize = 0x00c;
pub const FH_INT_STATUS: usize = 0x010;
pub const RESET: usize = 0x020;
pub const GP_CNTRL: usize = 0x024;
pub const HW_REV: usize = 0x028;
/// En BZ y posteriores; en los viejos ese desplazamiento es `EEPROM_REG`.
pub const FUNC_SCRATCH: usize = 0x02c;
pub const EEPROM_REG: usize = 0x02c;
pub const EEPROM_GP: usize = 0x030;
pub const OTP_GP: usize = 0x034;
pub const GIO_REG: usize = 0x03c;
pub const GP_DRIVER: usize = 0x050;
pub const DRV_GP1: usize = 0x054;
pub const DRV_GP1_SET: usize = 0x058;
pub const DRV_GP1_CLR: usize = 0x05c;
pub const MBOX_SET: usize = 0x088;
pub const LED: usize = 0x094;
pub const HW_RF_ID: usize = 0x09c;
pub const DRAM_INT_TBL: usize = 0x0a0;
pub const MAC_SHADOW: usize = 0x0a8;
pub const LTR_LONG_VAL: usize = 0x0d4;
pub const LTR_LAST_MSG: usize = 0x0dc;
pub const GIO_CHICKEN: usize = 0x100;
pub const IPC_STATE: usize = 0x110;
pub const IPC_SLEEP_CONTROL: usize = 0x114;
pub const IPC_SLEEP_SUSPEND: u32 = 3;
pub const DOORBELL_VECTOR: usize = 0x130;
pub const ANA_PLL_CFG: usize = 0x20c;
pub const MONITOR_CFG: usize = 0x214;
pub const HW_REV_WA: usize = 0x22c;
pub const DBG_HPET_MEM: usize = 0x240;
pub const DBG_LINK_PWR: usize = 0x250;

/// Contexto de arranque de la serie 22000.
pub const CTXT_INFO_BA: usize = 0x040;
/// Contexto de arranque desde AX210.
pub const CTXT_INFO_BOOT_CTRL: usize = 0x000;
pub const CTXT_INFO_ADDR: usize = 0x118;
pub const IML_DATA_ADDR: usize = 0x120;
pub const IML_SIZE_ADDR: usize = 0x128;
pub const AUTO_FUNC_BOOT_ENA: u32 = 1 << 1;

// HW_IF_CONFIG.
pub const IF_HAP_WAKE: u32 = 0x0008_0000;
pub const IF_EEPROM_SEM: u32 = 0x0020_0000;
pub const IF_PCI_OWN: u32 = 0x0040_0000;
pub const IF_AMT: u32 = 0x0100_0000;
pub const IF_ME_OWN: u32 = 0x0200_0000;
pub const IF_WAKE_ME: u32 = 0x0800_0000;
pub const IF_WAKE_ME_PCIE: u32 = 0x1000_0000;
pub const IF_PERSISTENCE: u32 = 0x4000_0000;
/// Los campos que dicen al firmware qué radio y qué MAC hay.
pub const IF_MAC_DASH: u32 = 0x3;
pub const IF_MAC_STEP: u32 = 0xc;
pub const IF_PHY_TYPE: u32 = 0x0c00;
pub const IF_PHY_DASH: u32 = 0x3000;
pub const IF_PHY_STEP: u32 = 0xc000;
pub const IF_RADIO_SI: u32 = 0x200;
pub const IF_MAC_SI: u32 = 0x100;

pub const MBOX_OS_ALIVE: u32 = 1 << 5;

// INT e INT_MASK.
pub const INT_FH_RX: u32 = 1 << 31;
pub const INT_HW_ERR: u32 = 1 << 29;
pub const INT_RX_PERIODIC: u32 = 1 << 28;
pub const INT_FH_TX: u32 = 1 << 27;
pub const INT_SW_ERR: u32 = 1 << 25;
pub const INT_RF_KILL: u32 = 1 << 7;
pub const INT_CT_KILL: u32 = 1 << 6;
pub const INT_SW_RX: u32 = 1 << 3;
pub const INT_RESET_DONE: u32 = 1 << 2;
pub const INT_WAKEUP: u32 = 1 << 1;
pub const INT_ALIVE: u32 = 1 << 0;
pub const INT_TODAS: u32 = INT_FH_RX
    | INT_HW_ERR
    | INT_FH_TX
    | INT_SW_ERR
    | INT_RF_KILL
    | INT_SW_RX
    | INT_WAKEUP
    | INT_RESET_DONE
    | INT_ALIVE
    | INT_RX_PERIODIC;
pub const FH_INT_RX: u32 = 1 << 30 | 1 << 17 | 1 << 16;
pub const FH_INT_TX: u32 = 1 << 1 | 1 << 0;

// RESET.
pub const RESET_NEVO: u32 = 0x001;
pub const RESET_NMI: u32 = 0x002;
pub const RESET_SW: u32 = 0x080;
pub const RESET_MASTER_DISABLED: u32 = 0x100;
pub const RESET_STOP_MASTER: u32 = 0x200;

// GP_CNTRL.
pub const GP_CLOCK_READY: u32 = 1 << 0;
pub const GP_INIT_DONE: u32 = 1 << 2;
pub const GP_ACCESS_REQ: u32 = 1 << 3;
pub const GP_GOING_TO_SLEEP: u32 = 1 << 4;
pub const GP_BZ_MAC_INIT: u32 = 1 << 6;
pub const GP_BZ_ROM_START: u32 = 1 << 7;
pub const GP_XTAL_ON: u32 = 1 << 10;
pub const GP_BZ_MAC_STATUS: u32 = 1 << 20;
pub const GP_BZ_ACCESS_REQ: u32 = 1 << 21;
pub const GP_RFKILL_WAKE: u32 = 1 << 26;
/// A 1, el interruptor deja usar la radio.
pub const GP_RADIO_PERMITIDA: u32 = 1 << 27;
pub const GP_BZ_MASTER_DISABLED: u32 = 1 << 28;
pub const GP_BZ_STOP_MASTER: u32 = 1 << 29;
pub const GP_BZ_SW_RESET: u32 = 1 << 31;

// EEPROM y OTP.
pub const EEPROM_LISTO: u32 = 1 << 0;
pub const EEPROM_FIRMA: u32 = 0x7;
pub const OTP_DEVICE_SELECT: u32 = 1 << 16;
pub const OTP_ACCESS_MODE: u32 = 1 << 17;
pub const OTP_ECC_CORR: u32 = 1 << 20;
pub const OTP_ECC_UNCORR: u32 = 1 << 21;

/// 250 µs, con y sin «snoop».
pub const LTR_250US: u32 = 0x88fa_88fa;
pub const GIO_L0S_DISABLED: u32 = 0x2;
pub const GIO_NO_L0S_RX: u32 = 0x0080_0000;
pub const GIO_DIS_L0S_TIMER: u32 = 0x2000_0000;
pub const HPET_MEM_VAL: u32 = 0xffff_0000;
pub const LINK_PWR_DISABLED: u32 = 0x8000_0000;
pub const PLL_CFG_VAL: u32 = 0x0088_0300;
pub const MONITOR_XTAL: u32 = 0x10;
pub const GP1_MAC_SLEEP: u32 = 0x1;
pub const GP1_RFKILL: u32 = 0x2;
pub const GP1_CMD_BLOCKED: u32 = 0x4;
pub const GP1_CT_KILL_EXIT: u32 = 0x8;
pub const FUNC_SCRATCH_INIT: u32 = 0x0101_0101;
pub const IPC_RESET: u32 = 0x30;
pub const IPC_TOP_RESET_REQ: u32 = 1 << 6;
pub const SLEEP_SUSPEND: u32 = 3;
pub const SLEEP_RESUME: u32 = 0;
/// 64 × 32 µs entre interrupciones.
pub const COALESCE_NORMAL: u8 = 0x40;
pub const COALESCE_OPER_MODE: u32 = 1 << 31;
pub const LED_ENCENDIDO: u32 = 0x60;
pub const LED_APAGADO: u32 = 0x20;

/// Ventana al bloque SHR: se pone aquí la dirección con 2 (leer) o 3 (escribir)
/// en los bits 28 y 29, y el dato pasa por `HEEP_DATA`.
pub const HEEP_CTRL: usize = 0x0ec;
pub const HEEP_DATA: usize = 0x0f4;

// MSI-X.
pub const MSIX_FH_CAUSA: usize = 0x2800;
pub const MSIX_FH_MASCARA: usize = 0x2804;
pub const MSIX_HW_CAUSA: usize = 0x2808;
pub const MSIX_HW_MASCARA: usize = 0x280c;
pub const MSIX_AUTOMASK: usize = 0x2810;
pub const MSIX_RX_IVAR: usize = 0x2880;
pub const MSIX_IVAR: usize = 0x2890;
/// La causa no se borra sola al entregarla.
pub const MSIX_NO_AUTOBORRA: u8 = 1 << 7;
pub const MFH_Q0: u32 = 1 << 0;
pub const MFH_Q1: u32 = 1 << 1;
pub const MFH_D2S_0: u32 = 1 << 16;
pub const MFH_D2S_1: u32 = 1 << 17;
pub const MFH_S2D: u32 = 1 << 19;
pub const MFH_ERROR: u32 = 1 << 21;
pub const MHW_ALIVE: u32 = 1 << 0;
pub const MHW_WAKEUP: u32 = 1 << 1;
pub const MHW_IML: u32 = 1 << 1;
pub const MHW_RESET_DONE: u32 = 1 << 2;
pub const MHW_TOP_FATAL: u32 = 1 << 3;
pub const MHW_SW_ERR_BZ: u32 = 1 << 5;
pub const MHW_CT_KILL: u32 = 1 << 6;
pub const MHW_RF_KILL: u32 = 1 << 7;
pub const MHW_PERIODIC: u32 = 1 << 8;
pub const MHW_SW_ERR: u32 = 1 << 25;
pub const MHW_SCD: u32 = 1 << 26;
pub const MHW_FH_TX: u32 = 1 << 27;
pub const MHW_HW_ERR: u32 = 1 << 29;
pub const MHW_HAP: u32 = 1 << 30;

/// Las que se atienden, por registro.
pub const MFH_TODAS: u32 = MFH_Q0 | MFH_D2S_0 | MFH_D2S_1 | MFH_S2D | MFH_ERROR;
pub const MHW_COMUNES: u32 = MHW_ALIVE
    | MHW_WAKEUP
    | MHW_RESET_DONE
    | MHW_TOP_FATAL
    | MHW_CT_KILL
    | MHW_RF_KILL
    | MHW_PERIODIC
    | MHW_SCD
    | MHW_FH_TX
    | MHW_HW_ERR
    | MHW_HAP;

// Ventana a la memoria y a los periféricos del chip.
pub const HBUS_MEM_RADDR: usize = 0x40c;
pub const HBUS_MEM_WADDR: usize = 0x410;
pub const HBUS_MEM_WDAT: usize = 0x418;
pub const HBUS_MEM_RDAT: usize = 0x41c;
pub const HBUS_PRPH_WADDR: usize = 0x444;
pub const HBUS_PRPH_RADDR: usize = 0x448;
pub const HBUS_PRPH_WDAT: usize = 0x44c;
pub const HBUS_PRPH_RDAT: usize = 0x450;
pub const HBUS_WRPTR: usize = 0x460;

// Flow handler: lo que mueve los datos entre la memoria y el chip.
pub const FH_TFDIB_CTRL0_9: usize = 0x1900 + 8 * 9;
pub const FH_TFDIB_CTRL1_9: usize = 0x1904 + 8 * 9;
pub const FH_KW_ADDR: usize = 0x197c;
pub const FH_SRVC_SRAM_9: usize = 0x19c8;
pub const FH_RX_STTS_WPTR: usize = 0x1bc0;
pub const FH_RX_RBDCB_BASE: usize = 0x1bc4;
pub const FH_RX_WPTR: usize = 0x1bc8;
pub const FH_RX_RDPTR: usize = 0x1bcc;
pub const FH_RCSR_CONFIG: usize = 0x1c00;
pub const FH_RCSR_RBDCB_WPTR: usize = 0x1c08;
pub const FH_RCSR_FLUSH: usize = 0x1c10;
pub const FH_RSSR_STATUS: usize = 0x1c44;
pub const FH_TX_CHICKEN: usize = 0x1e98;
pub const FH_TSSR_TX_STATUS: usize = 0x1eb0;
pub const FH_TSSR_TX_ERROR: usize = 0x1eb8;
pub const FH_UCODE_LOAD_STATUS: usize = 0x1af0;
pub const FH_TX_CANALES: usize = 8;
/// Canal de servicio: por él se copia el firmware.
pub const FH_CANAL_SERVICIO: usize = 9;
pub const FH_RX_IDLE: u32 = 0x0100_0000;
pub const FH_TX_ENABLE: u32 = 0x8000_0000;
pub const FH_TX_CREDIT: u32 = 0x8;
pub const FH_TX_IRQ_FIN: u32 = 0x0010_0000;
pub const FH_TX_BUF_VALID: u32 = 0x3;
pub const FH_CHICKEN_AUTO_RETRY: u32 = 0x2;
/// Lo más que se copia de un golpe al chip.
pub const FH_TB_MAX: usize = 0x20000;
/// `RFH_Q_FRBDCB_WIDX_TRG(0)`: índice de escritura de la cola RX desde 9000.
pub const RFH_WIDX_TRG: usize = 0x1c80;

pub const fn fh_tx_config(canal: usize) -> usize {
    0x1d00 + 0x20 * canal
}

pub const fn fh_tx_buf_sts(canal: usize) -> usize {
    0x1d08 + 0x20 * canal
}

/// Dónde se dice la base del anillo de la cola `n` (primera generación).
pub const fn fh_cbbc(n: usize) -> usize {
    if n < 16 {
        0x19d0 + 4 * n
    } else if n < 20 {
        0x1bf0 + 4 * (n - 16)
    } else {
        0x1b20 + 4 * (n - 20)
    }
}

// Periféricos.
pub const APMG_CLK_CTRL: u32 = 0x3000;
pub const APMG_CLK_EN: u32 = 0x3004;
pub const APMG_CLK_DIS: u32 = 0x3008;
pub const APMG_PS_CTRL: u32 = 0x300c;
/// Desde la serie 8000 ese desplazamiento suelta los procesadores.
pub const RELEASE_CPU_RESET: u32 = 0x300c;
pub const RELEASE_CPU_RESET_BIT: u32 = 1 << 24;
pub const APMG_PCIDEV_STT: u32 = 0x3010;
pub const APMG_RTC_INT_STT: u32 = 0x301c;
pub const APMG_DIGITAL_SVR: u32 = 0x3058;
pub const APMG_CLK_DMA: u32 = 0x200;
pub const APMG_EARLY_PWR_OFF_DIS: u32 = 0x0040_0000;
pub const APMG_PWR_SRC: u32 = 0x0300_0000;
pub const APMG_PWR_VAUX: u32 = 0x0200_0000;
pub const APMG_SVR_VOLTAGE: u32 = 0x1e0;
pub const APMG_SVR_1_32: u32 = 0x60;
pub const APMG_PERSIST_DIS: u32 = 0x200;
pub const APMG_L1_ACT_DIS: u32 = 0x800;
pub const APMG_WAKE_ME: u32 = 0x4000;
pub const APMG_RTC_RFKILL: u32 = 0x1000_0000;
pub const LMPM_CPU2_HDR: u32 = 0x1e7c;
pub const LMPM_CPU2_HDR_MEM: u32 = 0x42_0400;
pub const DEVICE_SET_NMI: u32 = 0xa0_1c30;
pub const DEVICE_SET_NMI_DRV: u32 = 1 << 7;
pub const LMPM_CHICK: u32 = 0xa0_1ff8;
pub const LMPM_CHICK_EXTENDED: u32 = 1;
pub const DEVICE_SYSTEM_TIME: u32 = 0xa0_206c;
pub const SCD_BASE: u32 = 0xa0_2c00;
pub const SCD_SRAM_BASE: u32 = SCD_BASE;
pub const SCD_DRAM_BASE: u32 = SCD_BASE + 0x8;
pub const SCD_TXFACT: u32 = SCD_BASE + 0x10;
pub const SCD_CHAIN_SEL: u32 = SCD_BASE + 0xe8;
pub const SCD_INTERRUPT_MASK: u32 = SCD_BASE + 0x108;
pub const SCD_GP_CTRL: u32 = SCD_BASE + 0x1a8;
pub const SCD_CHAINEXT_EN: u32 = SCD_BASE + 0x244;
pub const SCD_AGGR_SEL: u32 = SCD_BASE + 0x248;
pub const SCD_EN_CTRL: u32 = SCD_BASE + 0x254;
pub const SCD_GP_31_COLAS: u32 = 1 << 0;
pub const SCD_GP_AUTO_ACTIVE: u32 = 1 << 18;
pub const fn scd_lee(cola: usize) -> u32 {
    let c = cola as u32;
    if c < 20 { SCD_BASE + 0x68 + c * 4 } else { SCD_BASE + 0x2b4 + c * 4 }
}

pub const fn scd_estado(cola: usize) -> u32 {
    let c = cola as u32;
    if c < 20 { SCD_BASE + 0x10c + c * 4 } else { SCD_BASE + 0x334 + c * 4 }
}

/// Zonas de la memoria del planificador, desde su base.
pub const SCD_MEM_CONTEXTO: u32 = 0x600;
pub const SCD_MEM_TX_STTS: u32 = 0x6a0;
pub const SCD_MEM_TRADUCE: u32 = 0x7e0;
pub const HPM_UMAC_LTR: u32 = 0xa0_3480;
pub const HPM_MAC_LTR_CSR: u32 = 0xa0_348c;
pub const HPM_MAC_LTR_TODO: u32 = 0xf;
pub const HPM_HIPM_GEN: u32 = 0xa0_3458;
pub const HPM_PG_EN: u32 = 1 << 0;
pub const HPM_SLP_EN: u32 = 1 << 1;
pub const HPM_FORCE_ACTIVE: u32 = 1 << 10;
pub const HPM_DEBUG: u32 = 0xa0_3440;
pub const HPM_PERSISTENCE: u32 = 1 << 12;
pub const PREG_WPROT_9000: u32 = 0xa0_4ce0;
pub const PREG_WPROT_22000: u32 = 0xa0_4d00;
pub const PREG_WFPM_ACCESS: u32 = 1 << 12;
pub const WFPM_CTRL: u32 = 0xa0_3030;
pub const WFPM_AUX_OWNER: u32 = 0x8000_0000;
pub const WFMP_MAC_ADDR_0: u32 = 0xa0_3080;
pub const WFMP_MAC_ADDR_1: u32 = 0xa0_3084;
pub const WFPM_OTP_CFG1: u32 = 0xa0_3098;
pub const WFPM_GP2: u32 = 0xa0_30b4;
pub const WFPM_4PHS_REQ: u32 = 0xa0_33f8;
pub const WFPM_4PHS_ACK: u32 = 0xa0_33fc;
pub const WFPM_4PHS_CNVR_TOP: u32 = 1 << 6;
pub const LMPM_PAGE_PASS: u32 = 0xa0_3824;
pub const LMPM_PAGE_PASS_POS: u32 = 1 << 20;
pub const OSC_CLK: u32 = 0xa0_4068;
pub const OSC_CLK_FORCE: u32 = 0x8;
pub const UREG_CHICK: u32 = 0xa0_5c00;
pub const UREG_CHICK_MSI: u32 = 1 << 24;
pub const UREG_CHICK_MSIX: u32 = 1 << 25;
pub const UREG_HALT_UMAC: u32 = 1 << 31;
/// `IMR_UREG_CHICK`, ya con el desplazamiento de AX210.
pub const IMR_UREG_CHICK: u32 = 0xd0_5c00;
pub const UREG_DOORBELL: u32 = 0xa0_5c04;
pub const DOORBELL_NMI: u32 = 1 << 0;
pub const DOORBELL_RESET: u32 = 0x3;
pub const DOORBELL_SUSPEND: u32 = 1 << 18;
pub const DOORBELL_RESUME: u32 = 1 << 19;
pub const DOORBELL_PNVM: u32 = 1 << 20;
pub const UREG_NIC_NMI: u32 = 0xa0_5c10;
pub const NIC_NMI_DRIVER: u32 = 1 << 24;
pub const NIC_NMI_RESET: u32 = 0x0300_0000;
pub const UREG_UMAC_PC: u32 = 0xa0_5c18;
pub const UREG_LMAC1_PC: u32 = 0xa0_5c1c;
pub const UREG_LMAC2_PC: u32 = 0xa0_5c20;
pub const UREG_CPU_INIT_RUN: u32 = 0xa0_5c44;
pub const SB_MODIFY_CFG: u32 = 0xa0_3088;
pub const WFPM_LMAC1_PD: u32 = 0xa0_338c;
pub const WFPM_ARC1_PD: u32 = 0xa0_3044;
pub const HPM_SECONDARY_STATE: u32 = 0xa0_3404;
pub const SB_CPU_1_STATUS: u32 = 0xa0_1e30;
pub const SB_CPU_2_STATUS: u32 = 0xa0_1e34;
pub const UMAG_SB_CPU_1_STATUS: u32 = 0xa0_38c0;
pub const UMAG_SB_CPU_2_STATUS: u32 = 0xa0_38c4;
pub const RFH_GEN_STATUS_AX210: u32 = 0xa0_7824;
pub const RFH_DMA_CFG_AX210: u32 = 0xa0_7880;
pub const RFH_FRBDCB_BA: u32 = 0xa0_8000;
pub const RFH_FRBDCB_WIDX: u32 = 0xa0_8080;
pub const RFH_FRBDCB_RIDX: u32 = 0xa0_80c0;
pub const RFH_URBDCB_BA: u32 = 0xa0_8100;
pub const RFH_URBDCB_WIDX: u32 = 0xa0_8180;
pub const RFH_STTS_WPTR: u32 = 0xa0_8200;
pub const RFH_GEN_CFG: u32 = 0xa0_9800;
pub const RFH_GEN_STATUS: u32 = 0xa0_9808;
pub const RFH_RXQ_ACTIVE: u32 = 0xa0_980c;
pub const RFH_DMA_CFG: u32 = 0xa0_9820;
pub const RFH_DMA_IDLE: u32 = 1 << 31;
/// Bloque compartido del 7260, por el que se arregla su cristal de bajo consumo.
pub const SHR_BASE: u32 = 0xa1_0000;
pub const SHR_GP1: u32 = 0x01dc;
pub const SHR_DL_CFG: u32 = 0x01c4;
pub const SHR_XTAL_CFG: u32 = 0x01c0;
pub const SHR_GP1_XTAL_LP: u32 = 0x4;
pub const SHR_GP1_CHICKEN: u32 = 0x8000_0000;
pub const SHR_DL_CLOCK_UP: u32 = 0x100;
pub const SHR_XTAL_ON: u32 = 0x8000_0000;
pub const CNVI_PMU_BZ: u32 = 0xa2_d588;
pub const CNVI_PMU_SC: u32 = 0xa2_d688;
/// El enlace con la radio quedó forzado a su modo lento.
pub const CNVI_PMU_URM: u32 = 1 << 2;
pub const CNVI_AUX_CHIP: u32 = 0xa2_00b0;
pub const SD_REG_VER: u32 = 0xa2_9600;
pub const SD_REG_VER_AX210: u32 = 0xa2_b800;
/// Estado del FSEQ, la secuencia que comparten el wifi y el Bluetooth.
pub const FSEQ: [(&str, u32); 9] = [
    ("código de error", 0xa3_40c8),
    ("versión inicial de TOP", 0xa3_4038),
    ("versión inicial de CNVIO", 0xa3_403c),
    ("versión de OTP", 0xa3_40fc),
    ("contenido de TOP", 0xa3_40f4),
    ("señal de vida", 0xa3_40f0),
    ("CNVi", 0xa3_408c),
    ("CNVr", 0xa3_4090),
    ("versión del Bluetooth", 0xa3_4044),
];

/// Lo que el firmware escribe en memoria cuando ya quedó velando.
pub const SUENO_DORMIDO: u32 = 0xd3;

/// Del registro de capacidades de energía de PCI: da PME en D3, con la corriente
/// puesta y con la auxiliar.
pub const PME_D3_CALIENTE: u16 = 1 << 14;
pub const PME_D3_FRIO: u16 = 1 << 15;
/// Del de control.
pub const PME_HABILITADA: u16 = 1 << 8;
pub const PME_ESTADO: u16 = 1 << 15;
