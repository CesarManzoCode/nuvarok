//! Qué chip es, leído de `AR_SREV`.

pub const V5416_PCIE: u32 = 0xc;
pub const V5416_PCI: u32 = 0xd;
pub const V9160: u32 = 0x40;
pub const V9280: u32 = 0x80;
pub const V9285: u32 = 0xc0;
pub const V9271: u32 = 0x140;
pub const V9287: u32 = 0x180;
pub const V9300: u32 = 0x1c0;
pub const V9485: u32 = 0x240;
pub const V9462: u32 = 0x280;
pub const V9565: u32 = 0x2c0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub mac: u32,
    pub rev: u32,
    pub pcie: bool,
}

impl Version {
    /// De lo leído en `AR_SREV` (0x4020).
    pub fn de_srev(srev: u32) -> Version {
        if srev & 0xff == 0xff {
            let mac = (srev & 0xfffc_0000) >> 18;
            let pcie = mac == V9462 || mac == V9565 || srev & 0x2000 == 0;
            Version { mac, rev: (srev & 0xf00) >> 8, pcie }
        } else {
            let mac = (srev & 0xf0) >> 4;
            Version { mac, rev: srev & 7, pcie: mac == V5416_PCIE }
        }
    }

    /// `true` si este HAL sabe manejarlo.
    pub fn conocido(&self) -> bool {
        matches!(
            self.mac,
            V5416_PCI | V5416_PCIE | V9160 | V9280 | V9285 | V9287 | V9271 | V9300 | V9485 | V9462 | V9565
        )
    }

    pub fn es_5416(&self) -> bool {
        self.mac == V5416_PCI || self.mac == V5416_PCIE
    }
    pub fn es_9160(&self) -> bool {
        self.mac == V9160
    }
    pub fn es_9280(&self) -> bool {
        self.mac == V9280
    }
    pub fn es_9285(&self) -> bool {
        self.mac == V9285
    }
    pub fn es_9287(&self) -> bool {
        self.mac == V9287
    }
    pub fn es_9271(&self) -> bool {
        self.mac == V9271
    }
    pub fn es_9485(&self) -> bool {
        self.mac == V9485
    }
    pub fn es_9462(&self) -> bool {
        self.mac == V9462
    }
    pub fn es_9565(&self) -> bool {
        self.mac == V9565
    }
    /// AR9380/9382/9390, no el AR9580 (mismo número, revisión 4 en adelante).
    pub fn es_9380(&self) -> bool {
        self.mac == V9300 && self.rev < 4
    }
    pub fn es_9580(&self) -> bool {
        self.mac == V9300 && self.rev >= 4
    }
    /// AR9280 en adelante.
    pub fn desde_9280(&self) -> bool {
        self.mac >= V9280
    }
    /// La familia AR9003: otro PHY, otros descriptores, otra EEPROM.
    pub fn es_9003(&self) -> bool {
        self.mac >= V9300
    }
    /// AR9287 1.3 en adelante lleva el MAC a 117 MHz con una FIFO asíncrona.
    pub fn fifo_asincrona(&self) -> bool {
        self.es_9287() && self.rev >= 3
    }
    pub fn desde_5416_22(&self) -> bool {
        (self.es_5416() && self.rev >= 2) || self.mac >= 0x14
    }

    pub fn nombre(&self) -> &'static str {
        match self.mac {
            V5416_PCI | V5416_PCIE => "AR5416",
            V9160 => "AR9160",
            V9280 => "AR9280",
            V9285 => "AR9285",
            V9287 => "AR9287",
            V9271 => "AR9271",
            V9300 if self.rev >= 4 => "AR9580",
            V9300 => "AR9380",
            V9485 => "AR9485",
            V9462 => "AR9462",
            V9565 => "QCA9565",
            _ => "Atheros desconocido",
        }
    }
}
