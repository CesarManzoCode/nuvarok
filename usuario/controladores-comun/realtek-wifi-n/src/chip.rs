//! Los chips que cubre la parte común y lo que distingue a cada uno: tablas,
//! reparto de páginas, valores de calibración, formatos y firmware. El transporte
//! cambia algunas tablas (las placas PCI y SDIO traen las suyas).

use crate::bus::TipoBus;

/// Familia de silicio. 8188C, 8191C y 8192C comparten todo salvo los caminos.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chip {
    R8192C,
    R8188E,
    R8188F,
    R8192E,
    R8723A,
    R8723B,
}

impl Chip {
    pub fn nombre(self) -> &'static str {
        match self {
            Chip::R8192C => "RTL8192C",
            Chip::R8188E => "RTL8188E",
            Chip::R8188F => "RTL8188F",
            Chip::R8192E => "RTL8192E",
            Chip::R8723A => "RTL8723A",
            Chip::R8723B => "RTL8723B",
        }
    }

    /// Los que mandan H2C con los números y buzones de la segunda generación.
    pub(crate) fn h2c_nuevo(self) -> bool {
        !matches!(self, Chip::R8192C | Chip::R8723A)
    }

    /// Los de descriptor de envío de 40 bytes y de recepción de 24. El 8188E es
    /// de segunda generación pero conserva los antiguos.
    pub(crate) fn desc_nuevo(self) -> bool {
        matches!(self, Chip::R8188F | Chip::R8192E | Chip::R8723B)
    }

    /// Los combinados con Bluetooth en el mismo chip.
    pub fn con_bluetooth(self) -> bool {
        matches!(self, Chip::R8723A | Chip::R8723B)
    }

    pub(crate) fn llt_automatica(self) -> bool {
        matches!(self, Chip::R8188F | Chip::R8192E | Chip::R8723B)
    }
}

/// Reparto de las páginas del búfer de envío entre las colas.
pub(crate) struct Paginas {
    pub total: u8,
    pub alta: u8,
    pub baja: u8,
    pub normal: u8,
}

pub(crate) fn paginas(chip: Chip) -> Paginas {
    let (total, alta, baja, normal) = match chip {
        Chip::R8192C | Chip::R8723A => (0xf8, 0x0c, 0x02, 0x02),
        Chip::R8188F => (0xf7, 0x0c, 0x02, 0x02),
        Chip::R8188E => (0xa9, 0x29, 0x1c, 0x1c),
        Chip::R8192E => (0xf3, 0x08, 0x0c, 0x00),
        Chip::R8723B => (0xf7, 0x0c, 0x02, 0x02),
    };
    Paginas { total, alta, baja, normal }
}

/// El tamaño de página de los búferes como lo lleva `REG_PBP`: 0 = 64 bytes,
/// 1 = 128, 2 = 256, 3 = 512, 4 = 1024. `None` = ese registro no se toca.
pub(crate) fn pagina(v: &Variante) -> Option<u32> {
    match v.chip {
        Chip::R8192E => None,
        Chip::R8192C | Chip::R8723A | Chip::R8188E => Some(1),
        // Por SDIO el 8723B usa páginas de 128.
        Chip::R8723B if v.bus != TipoBus::Usb => Some(1),
        Chip::R8188F | Chip::R8723B => Some(2),
    }
}

/// Límite del búfer de recepción (`REG_TRXFF_BNDY + 2`).
pub(crate) fn borde_recepcion(chip: Chip) -> u16 {
    match chip {
        Chip::R8192C | Chip::R8723A => 0x27ff,
        Chip::R8188E => 0x25ff,
        Chip::R8188F | Chip::R8723B => 0x3f7f,
        Chip::R8192E => 0x3cff,
    }
}

/// Entradas de la memoria de claves por hardware.
pub(crate) fn claves(chip: Chip) -> u8 {
    match chip {
        Chip::R8188F => 16,
        Chip::R8192C | Chip::R8188E | Chip::R8723A => 32,
        Chip::R8192E | Chip::R8723B => 64,
    }
}

/// Identificadores de estación que distingue el MAC.
pub(crate) fn estaciones(chip: Chip) -> u8 {
    match chip {
        Chip::R8188F => 16,
        Chip::R8192C | Chip::R8188E | Chip::R8723A => 32,
        Chip::R8192E | Chip::R8723B => 128,
    }
}

/// Valores con los que se enciende el ADDA durante la calibración: 1T, 2T A y B.
pub(crate) fn adda(chip: Chip) -> (u32, u32, u32, u32) {
    match chip {
        Chip::R8192C | Chip::R8723A => (0x0b1b25a0, 0x0bdb25a0, 0x04db25a4, 0x0b1b25a4),
        Chip::R8188E => (0x0b1b25a0, 0x0bdb25a0, 0x0bdb25a0, 0x0bdb25a0),
        Chip::R8188F => (0x03c00014, 0x03c00014, 0x03c00014, 0x03c00014),
        Chip::R8192E => (0x0fc01616, 0x0fc01616, 0x0fc01616, 0x0fc01616),
        Chip::R8723B => (0x01c00014, 0x01c00014, 0x01c00014, 0x01c00014),
    }
}

/// Lo que se supo del aparato al identificarlo y que decide tablas y firmware.
#[derive(Clone, Copy)]
pub(crate) struct Variante {
    pub chip: Chip,
    pub bus: TipoBus,
    /// Versión de corte del silicio.
    pub corte: u8,
    /// Fabricado por UMC (no TSMC).
    pub umc: bool,
    /// Antenas de envío y recepción.
    pub tx: u8,
    pub rx: u8,
    /// Radios en el chip.
    pub radios: u8,
    /// La placa lleva amplificador de potencia externo (8188RU).
    pub alta_potencia: bool,
    pub bluetooth: bool,
}

impl Variante {
    /// Los archivos de firmware de linux-firmware que le sirven, en orden.
    pub fn firmware(&self) -> &'static [&'static str] {
        match (self.chip, self.bus) {
            (Chip::R8192C, TipoBus::Usb) => {
                if !self.umc {
                    &["rtlwifi/rtl8192cufw_TMSC.bin"]
                } else if self.corte != 0 || self.tx == 2 {
                    &["rtlwifi/rtl8192cufw_B.bin"]
                } else {
                    &["rtlwifi/rtl8192cufw_A.bin"]
                }
            }
            (Chip::R8192C, _) => {
                if self.umc && self.corte != 0 && self.tx == 1 {
                    &["rtlwifi/rtl8192cfwU_B.bin", "rtlwifi/rtl8192cfw.bin"]
                } else if self.umc && self.corte == 0 {
                    &["rtlwifi/rtl8192cfwU.bin", "rtlwifi/rtl8192cfw.bin"]
                } else {
                    &["rtlwifi/rtl8192cfw.bin"]
                }
            }
            (Chip::R8188E, TipoBus::Usb) => &["rtlwifi/rtl8188eufw.bin"],
            (Chip::R8188E, _) => &["rtlwifi/rtl8188efw.bin"],
            (Chip::R8188F, _) => &["rtlwifi/rtl8188fufw.bin"],
            (Chip::R8192E, TipoBus::Usb) => &["rtlwifi/rtl8192eu_nic.bin"],
            (Chip::R8192E, _) => &["rtlwifi/rtl8192eefw.bin"],
            (Chip::R8723A, TipoBus::Usb) => {
                if self.corte == 0 {
                    &["rtlwifi/rtl8723aufw_A.bin"]
                } else if self.bluetooth {
                    &["rtlwifi/rtl8723aufw_B.bin"]
                } else {
                    &["rtlwifi/rtl8723aufw_B_NoBT.bin"]
                }
            }
            (Chip::R8723A, _) => {
                if self.corte == 0 {
                    &["rtlwifi/rtl8723fw.bin"]
                } else {
                    &["rtlwifi/rtl8723fw_B.bin", "rtlwifi/rtl8723fw.bin"]
                }
            }
            (Chip::R8723B, TipoBus::Usb) => &["rtlwifi/rtl8723bu_nic.bin"],
            (Chip::R8723B, TipoBus::Sdio) => &["rtlwifi/rtl8723bs_nic.bin"],
            (Chip::R8723B, TipoBus::Pci) => {
                &["rtlwifi/rtl8723befw_36.bin", "rtlwifi/rtl8723befw.bin"]
            }
        }
    }
}
