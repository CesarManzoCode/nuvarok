//! Qué gráfica es: se lee de `NV_PMC_BOOT_0`, no del identificador PCI, porque
//! de ese registro dependen las clases de sus canales y las secuencias.

use alloc::format;

use controlador::Fallo;
use controlador::pci::mmio::Registros;

pub const NVIDIA: u16 = 0x10de;

/// `NV_PMC_BOOT_0`.
const PMC_BOOT_0: usize = 0x000000;
/// `NV_PEXTDEV_BOOT_0`: las correas de la placa, entre ellas el cristal.
const PEXTDEV_BOOT_0: usize = 0x101000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Familia {
    Kepler,
    /// GM107 y GM108.
    Maxwell1,
    /// GM200, GM204 y GM206: desde aquí el firmware va firmado.
    Maxwell2,
    Pascal,
    Volta,
}

impl Familia {
    pub fn nombre(self) -> &'static str {
        match self {
            Familia::Kepler => "Kepler",
            Familia::Maxwell1 => "Maxwell 1",
            Familia::Maxwell2 => "Maxwell 2",
            Familia::Pascal => "Pascal",
            Familia::Volta => "Volta",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Chip {
    pub boot0: u32,
    /// Número de conjunto de chips: 0xe4 = GK104, 0x117 = GM107, 0x140 = GV100…
    pub conjunto: u16,
    pub familia: Familia,
    pub cristal_khz: u32,
}

impl Chip {
    pub fn leer(regs: &Registros) -> Result<Chip, Fallo> {
        let boot0 = regs.leer32(PMC_BOOT_0);
        if boot0 == 0xffff_ffff {
            return Err(Fallo::ausente("la gráfica NVIDIA no contesta en el BAR0"));
        }
        let conjunto = ((boot0 & 0x1ff0_0000) >> 20) as u16;
        let familia = match conjunto {
            0xe4 | 0xe6 | 0xe7 | 0xf0 | 0xf1 | 0x106 | 0x108 => Familia::Kepler,
            0x117 | 0x118 => Familia::Maxwell1,
            0x120 | 0x124 | 0x126 => Familia::Maxwell2,
            0x130 | 0x132 | 0x134 | 0x136 | 0x137 | 0x138 => Familia::Pascal,
            0x140 => Familia::Volta,
            _ => {
                return Err(Fallo::no_soportado(&format!(
                    "NVIDIA con NV_PMC_BOOT_0 {boot0:#010x} (chip {conjunto:#05x}): este módulo \
                     maneja Kepler, Maxwell, Pascal y Volta"
                )));
            }
        };
        let correas = regs.leer32(PEXTDEV_BOOT_0);
        let cristal_khz = match correas & 0x0040_0040 {
            0x0000_0000 => 13_500,
            0x0000_0040 => 14_318,
            0x0040_0000 => 27_000,
            _ => 25_000,
        };
        Ok(Chip { boot0, conjunto, familia, cristal_khz })
    }

    pub fn nombre(&self) -> &'static str {
        match self.conjunto {
            0xe4 => "GK104",
            0xe6 => "GK106",
            0xe7 => "GK107",
            0xf0 => "GK110",
            0xf1 => "GK110B",
            0x106 => "GK208B",
            0x108 => "GK208",
            0x117 => "GM107",
            0x118 => "GM108",
            0x120 => "GM200",
            0x124 => "GM204",
            0x126 => "GM206",
            0x130 => "GP100",
            0x132 => "GP102",
            0x134 => "GP104",
            0x136 => "GP106",
            0x137 => "GP107",
            0x138 => "GP108",
            0x140 => "GV100",
            _ => "NVIDIA",
        }
    }
}
