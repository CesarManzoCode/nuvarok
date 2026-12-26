//! Registros del controlador HD Audio (especificación High Definition Audio
//! 1.0a). Los desplazamientos son
//! desde el comienzo del BAR 0. Es la tabla de la especificación: no todo se usa.

#![allow(dead_code)]

// --- Controlador ------------------------------------------------------------------------------

pub const GCAP: usize = 0x00;
pub const VMIN: usize = 0x02;
pub const VMAJ: usize = 0x03;
pub const GCTL: usize = 0x08;
pub const WAKEEN: usize = 0x0c;
pub const STATESTS: usize = 0x0e;
pub const GSTS: usize = 0x10;
pub const INTCTL: usize = 0x20;
pub const INTSTS: usize = 0x24;
pub const CORBLBASE: usize = 0x40;
pub const CORBUBASE: usize = 0x44;
pub const CORBWP: usize = 0x48;
pub const CORBRP: usize = 0x4a;
pub const CORBCTL: usize = 0x4c;
pub const CORBSTS: usize = 0x4d;
pub const CORBSIZE: usize = 0x4e;
pub const RIRBLBASE: usize = 0x50;
pub const RIRBUBASE: usize = 0x54;
pub const RIRBWP: usize = 0x58;
pub const RINTCNT: usize = 0x5a;
pub const RIRBCTL: usize = 0x5c;
pub const RIRBSTS: usize = 0x5d;
pub const RIRBSIZE: usize = 0x5e;
pub const ICOI: usize = 0x60;
pub const ICII: usize = 0x64;
pub const ICIS: usize = 0x68;
pub const DPLBASE: usize = 0x70;
pub const DPUBASE: usize = 0x74;

/// Tamaño del BAR 0 que se mapea (16 KiB: 30 descriptores de flujo caben).
pub const LARGO_REGISTROS: usize = 0x4000;

pub mod gctl {
    /// 0 = controlador en reinicio.
    pub const CRST: u32 = 1 << 0;
    pub const FCNTRL: u32 = 1 << 1;
    /// Aceptar respuestas no solicitadas.
    pub const UNSOL: u32 = 1 << 8;
}

pub mod intctl {
    pub const GIE: u32 = 1 << 31;
    pub const CIE: u32 = 1 << 30;
}

pub mod intsts {
    pub const GIS: u32 = 1 << 31;
    pub const CIS: u32 = 1 << 30;
    pub const FLUJOS: u32 = 0x3fff_ffff;
}

pub mod corbctl {
    pub const CMEIE: u8 = 1 << 0;
    pub const RUN: u8 = 1 << 1;
}

pub mod rirbctl {
    pub const RINTCTL: u8 = 1 << 0;
    pub const DMA: u8 = 1 << 1;
    pub const OIC: u8 = 1 << 2;
}

pub mod rirbsts {
    pub const RINTFL: u8 = 1 << 0;
    pub const OIS: u8 = 1 << 2;
}

pub const CORBRP_RESET: u16 = 1 << 15;
pub const RIRBWP_RESET: u16 = 1 << 15;

// --- Descriptores de flujo (a partir de 0x80, 0x20 bytes cada uno) ---------------------------

pub const SD_BASE: usize = 0x80;
pub const SD_TAMANO: usize = 0x20;
pub const SD_CTL: usize = 0x00;
/// Byte alto de SDCTL: bits 7:4 = número (etiqueta) de flujo.
pub const SD_CTL_FLUJO: usize = 0x02;
pub const SD_STS: usize = 0x03;
pub const SD_LPIB: usize = 0x04;
pub const SD_CBL: usize = 0x08;
pub const SD_LVI: usize = 0x0c;
pub const SD_FIFOS: usize = 0x10;
pub const SD_FMT: usize = 0x12;
pub const SD_BDPL: usize = 0x18;
pub const SD_BDPU: usize = 0x1c;

pub mod sdctl {
    pub const SRST: u8 = 1 << 0;
    pub const RUN: u8 = 1 << 1;
    pub const IOCE: u8 = 1 << 2;
    pub const FEIE: u8 = 1 << 3;
    pub const DEIE: u8 = 1 << 4;
}

pub mod sdsts {
    pub const BCIS: u8 = 1 << 2;
    pub const FIFOE: u8 = 1 << 3;
    pub const DESE: u8 = 1 << 4;
    pub const FIFORDY: u8 = 1 << 5;
}

// --- Espacio de configuración PCI -------------------------------------------------------------

/// Intel: selección de clase de tráfico (`TCSEL`); los 3 bits bajos en 0 = TC0.
pub const PCI_TCSEL: u32 = 0x44;
