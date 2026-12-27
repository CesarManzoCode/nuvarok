//! Registros del chip: índices de palabra de 32 bits, de los encabezados que
//! publica AMD (`asic_reg/{dce,gmc,oss,bif}/*_d.h` y `*_sh_mask.h`, con
//! licencia MIT). Solo los que se usan. Fuentes: `I-088`.

#![allow(dead_code)]

// --- Memoria (GMC) ----------------------------------------------------------------------

pub const VM_L2_CNTL: u32 = 0x0500;
pub const VM_L2_CNTL2: u32 = 0x0501;
pub const VM_L2_CNTL3: u32 = 0x0502;
pub const VM_CONTEXT0_CNTL: u32 = 0x0504;
pub const VM_CONTEXT1_CNTL: u32 = 0x0505;
pub const VM_CONTEXT0_CNTL2: u32 = 0x050c;
pub const VM_CONTEXT1_CNTL2: u32 = 0x050d;
pub const VM_CONTEXT8_PAGE_TABLE_BASE_ADDR: u32 = 0x050e;
pub const VM_INVALIDATE_REQUEST: u32 = 0x051e;
pub const VM_INVALIDATE_RESPONSE: u32 = 0x051f;
pub const VM_CONTEXT1_PROTECTION_FAULT_STATUS: u32 = 0x0537;
pub const VM_CONTEXT1_PROTECTION_FAULT_ADDR: u32 = 0x053f;
pub const VM_CONTEXT0_PROTECTION_FAULT_DEFAULT_ADDR: u32 = 0x0546;
pub const VM_CONTEXT1_PROTECTION_FAULT_DEFAULT_ADDR: u32 = 0x0547;
pub const VM_CONTEXT0_PAGE_TABLE_BASE_ADDR: u32 = 0x054f;
pub const VM_CONTEXT0_PAGE_TABLE_START_ADDR: u32 = 0x0557;
pub const VM_CONTEXT1_PAGE_TABLE_START_ADDR: u32 = 0x0558;
pub const VM_CONTEXT0_PAGE_TABLE_END_ADDR: u32 = 0x055f;
pub const VM_CONTEXT1_PAGE_TABLE_END_ADDR: u32 = 0x0560;
pub const VM_L2_CNTL4: u32 = 0x0578;
pub const MC_VM_FB_LOCATION: u32 = 0x0809;
pub const MC_VM_SYSTEM_APERTURE_LOW_ADDR: u32 = 0x080d;
pub const MC_VM_SYSTEM_APERTURE_HIGH_ADDR: u32 = 0x080e;
pub const MC_VM_SYSTEM_APERTURE_DEFAULT_ADDR: u32 = 0x080f;
pub const MC_VM_MX_L1_TLB_CNTL: u32 = 0x0819;
pub const MC_SEQ_SUP_CNTL: u32 = 0x0a32;
pub const MC_SEQ_SUP_PGM: u32 = 0x0a33;
pub const MC_SEQ_TRAIN_WAKEUP_CNTL: u32 = 0x0a3a;
pub const MC_SEQ_IO_DEBUG_INDEX: u32 = 0x0a91;
pub const MC_SEQ_IO_DEBUG_DATA: u32 = 0x0a92;
/// `MC_SEQ_TRAIN_WAKEUP_CNTL`: entrenamiento terminado en D0 y en D1.
pub const TRAIN_DONE_D0: u32 = 0x4000_0000;
pub const TRAIN_DONE_D1: u32 = 0x8000_0000;

// --- Bus, coherencia e interrupciones ----------------------------------------------------

pub const SRBM_STATUS2: u32 = 0x0393;
pub const SRBM_STATUS: u32 = 0x0394;
pub const SRBM_SOFT_RESET: u32 = 0x0398;
pub const HDP_NONSURFACE_BASE: u32 = 0x0b01;
pub const HDP_DEBUG0: u32 = 0x0bcc;
pub const CONFIG_MEMSIZE: u32 = 0x150a;
pub const INTERRUPT_CNTL: u32 = 0x151a;
pub const INTERRUPT_CNTL2: u32 = 0x151b;
pub const HDP_MEM_COHERENCY_FLUSH_CNTL: u32 = 0x1520;
pub const BIF_FB_EN: u32 = 0x1524;

/// Anillo de interrupciones de SI y CIK; en VI está en [`IH_VI`].
pub const IH_SI: u32 = 0x0f80;
pub const IH_VI: u32 = 0x0e30;
/// Desplazamientos desde la base del anillo.
pub const IH_RB_CNTL: u32 = 0;
pub const IH_RB_BASE: u32 = 1;
pub const IH_RB_RPTR: u32 = 2;
pub const IH_RB_WPTR: u32 = 3;
pub const IH_RB_WPTR_ADDR_HI: u32 = 4;
pub const IH_RB_WPTR_ADDR_LO: u32 = 5;
pub const IH_CNTL: u32 = 6;

// --- Pantalla: lo que va por tubería (se suma `tuberia_desplazamiento`) -------------------

pub const GRPH_ENABLE: u32 = 0x1a00;
pub const GRPH_CONTROL: u32 = 0x1a01;
pub const GRPH_SWAP_CNTL: u32 = 0x1a03;
pub const GRPH_PRIMARY_SURFACE_ADDRESS: u32 = 0x1a04;
pub const GRPH_SECONDARY_SURFACE_ADDRESS: u32 = 0x1a05;
pub const GRPH_PITCH: u32 = 0x1a06;
pub const GRPH_PRIMARY_SURFACE_ADDRESS_HIGH: u32 = 0x1a07;
pub const GRPH_SECONDARY_SURFACE_ADDRESS_HIGH: u32 = 0x1a08;
pub const GRPH_SURFACE_OFFSET_X: u32 = 0x1a09;
pub const GRPH_SURFACE_OFFSET_Y: u32 = 0x1a0a;
pub const GRPH_X_START: u32 = 0x1a0b;
pub const GRPH_Y_START: u32 = 0x1a0c;
pub const GRPH_X_END: u32 = 0x1a0d;
pub const GRPH_Y_END: u32 = 0x1a0e;
pub const INPUT_GAMMA_CONTROL: u32 = 0x1a10;
pub const GRPH_UPDATE: u32 = 0x1a11;
pub const GRPH_FLIP_CONTROL: u32 = 0x1a12;
pub const PRESCALE_GRPH_CONTROL: u32 = 0x1a2d;
pub const INPUT_CSC_CONTROL: u32 = 0x1a35;
pub const OUTPUT_CSC_CONTROL: u32 = 0x1a3c;
pub const DEGAMMA_CONTROL: u32 = 0x1a58;
pub const GAMUT_REMAP_CONTROL: u32 = 0x1a59;
pub const CUR_CONTROL: u32 = 0x1a66;
pub const CUR_SURFACE_ADDRESS: u32 = 0x1a67;
pub const CUR_SIZE: u32 = 0x1a68;
pub const CUR_SURFACE_ADDRESS_HIGH: u32 = 0x1a69;
pub const CUR_POSITION: u32 = 0x1a6a;
pub const CUR_HOT_SPOT: u32 = 0x1a6b;
pub const CUR_UPDATE: u32 = 0x1a6e;
pub const DC_LUT_RW_MODE: u32 = 0x1a78;
pub const DC_LUT_RW_INDEX: u32 = 0x1a79;
pub const DC_LUT_30_COLOR: u32 = 0x1a7c;
pub const DC_LUT_WRITE_EN_MASK: u32 = 0x1a7e;
pub const DC_LUT_CONTROL: u32 = 0x1a80;
pub const DC_LUT_BLACK_OFFSET_BLUE: u32 = 0x1a81;
pub const DC_LUT_WHITE_OFFSET_BLUE: u32 = 0x1a84;
pub const REGAMMA_CONTROL: u32 = 0x1aa0;
/// DCE6: alto de la imagen del escritorio. DCE8+ usa `LB_DESKTOP_HEIGHT`.
pub const DESKTOP_HEIGHT: u32 = 0x1ac1;
pub const LB_DESKTOP_HEIGHT: u32 = 0x1ac3;
pub const LB_INTERRUPT_MASK: u32 = 0x1ac8;
pub const LB_VBLANK_STATUS: u32 = 0x1acb;
pub const INT_MASK_DCE6: u32 = 0x1ad0;
pub const VBLANK_STATUS_DCE6: u32 = 0x1aef;
pub const VIEWPORT_START: u32 = 0x1b5c;
pub const VIEWPORT_SIZE: u32 = 0x1b5d;
pub const SCL_BYPASS_CONTROL: u32 = 0x1b45;
pub const CRTC_V_TOTAL: u32 = 0x1b87;
pub const CRTC_V_TOTAL_MIN: u32 = 0x1b88;
pub const CRTC_V_TOTAL_MAX: u32 = 0x1b89;
pub const CRTC_V_TOTAL_CONTROL: u32 = 0x1b8a;
pub const CRTC_CONTROL: u32 = 0x1b9c;
pub const CRTC_BLANK_CONTROL: u32 = 0x1b9d;
pub const CRTC_STATUS: u32 = 0x1ba3;
pub const CRTC_STATUS_POSITION: u32 = 0x1ba4;
pub const CRTC_STATUS_FRAME_COUNT: u32 = 0x1ba6;
pub const MASTER_UPDATE_LOCK: u32 = 0x1bbd;
pub const MASTER_UPDATE_MODE: u32 = 0x1bbe;
pub const FMT_BIT_DEPTH_CONTROL: u32 = 0x1bf2;

pub const VGA_HDP_CONTROL: u32 = 0x00ca;
pub const D1VGA_CONTROL: u32 = 0x00cc;
pub const VGA_MEMORY_DISABLE: u32 = 0x10;

pub const GRPH_ENABLE_EN: u32 = 1;
/// `GRPH_CONTROL`: profundidad de 32 bits, formato y modo de arreglo.
pub const GRPH_DEPTH_32BPP: u32 = 2;
pub const GRPH_FORMAT_SHIFT: u32 = 8;
pub const GRPH_FORMAT_ARGB8888: u32 = 0;
pub const GRPH_FORMAT_ARGB2101010: u32 = 1;
pub const GRPH_ARRAY_MODE_SHIFT: u32 = 20;
pub const GRPH_ARRAY_LINEAR_ALIGNED: u32 = 1;
pub const GRPH_UPDATE_PENDING: u32 = 0x4;
pub const GRPH_UPDATE_LOCK: u32 = 0x1_0000;
pub const GRPH_SURFACE_UPDATE_H_RETRACE_EN: u32 = 0x1;
pub const INPUT_GAMMA_NONE: u32 = 0;

pub const CURSOR_EN: u32 = 1;
pub const CURSOR_MODE_SHIFT: u32 = 8;
pub const CURSOR_24_8_PRE_MULT: u32 = 2;
pub const CURSOR_URGENT_SHIFT: u32 = 24;
pub const CURSOR_URGENT_1_2: u32 = 4;
pub const CURSOR_UPDATE_LOCK: u32 = 0x1_0000;

pub const CRTC_MASTER_EN: u32 = 1;
pub const CRTC_BLANK_DATA_EN: u32 = 0x100;
pub const CRTC_V_BLANK: u32 = 1;
pub const VBLANK_INT_MASK: u32 = 0x1;
pub const VBLANK_ACK: u32 = 0x10;

// --- Detección de enchufe (se suma `hpd_desplazamiento`) ---------------------------------

/// DCE6 y DCE8: tres registros por conector desde aquí.
pub const HPD_DCE8: u32 = 0x1807;
/// DCE10 y 11: ocho palabras por conector desde aquí.
pub const HPD_DCE10: u32 = 0x1898;
pub const HPD_INT_STATUS: u32 = 0;
pub const HPD_INT_CONTROL: u32 = 1;
pub const HPD_CONTROL: u32 = 2;
pub const HPD_SENSE: u32 = 0x2;
pub const HPD_INT_ACK: u32 = 0x1;
pub const HPD_INT_POLARITY: u32 = 0x100;
pub const HPD_INT_EN: u32 = 0x1_0000;
pub const HPD_EN: u32 = 0x1000_0000;

// --- Fuentes de interrupción ------------------------------------------------------------

/// `D1` es 1, `D2` es 2…; el dato 0 es el blanqueo vertical.
pub const IRQ_CRTC_PRIMERA: u32 = 1;
pub const IRQ_HPD: u32 = 42;
