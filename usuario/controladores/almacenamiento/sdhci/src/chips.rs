//! Lo propio de cada fabricante: qué rarezas tiene cada identificador y los
//! registros suyos (en la configuración PCI o por encima de 0x100) que hay que
//! programar para que ande.

use controlador::espera;
use controlador::pci::Capacidades as Configuracion;
use controlador::Fallo;
use sdmmc::Modo;

use crate::host::Ranura;
use crate::registros::{self as reg, estado, reloj};

/// Rarezas, como bits.
pub mod rareza {
    /// El DMA solo alcanza 32 bits.
    pub const DMA32: u32 = 1 << 0;
    /// No declara DMA pero lo tiene.
    pub const DMA_FORZADO: u32 = 1 << 1;
    pub const SIN_DMA: u32 = 1 << 2;
    pub const SIN_ADMA: u32 = 1 << 3;
    pub const SIN_DDR50: u32 = 1 << 4;
    /// Necesita el reloj antes de un reinicio.
    pub const RELOJ_ANTES: u32 = 1 << 6;
    /// La alimentación a veces no prende a la primera.
    pub const ALIMENTACION_INTEL: u32 = 1 << 7;
    pub const ESPERA_TRAS_ALIMENTAR: u32 = 1 << 8;
    /// No hay que escribir 0 antes de cambiar el voltaje.
    pub const ALIMENTACION_DIRECTA: u32 = 1 << 9;
    /// El bit 63 de las capacidades dice HS400.
    pub const HS400_EN_CAPS: u32 = 1 << 10;
    /// Zócalo de eMMC soldada.
    pub const EMMC: u32 = 1 << 11;
    /// Zócalo de un aparato SDIO soldado.
    pub const SOLO_SDIO: u32 = 1 << 12;
    /// Sin bit de alta velocidad en el control.
    pub const SIN_BIT_ALTA: u32 = 1 << 13;
    /// Reinicia orden y datos tras cambiar el bus.
    pub const REINICIAR_TRAS_CAMBIO: u32 = 1 << 14;
    pub const SIN_SDIO: u32 = 1 << 15;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Generico,
    /// `cola`: eMMC con motor de cola en +0x200.
    Intel { cola: bool },
    Amd,
    /// eMMC de los AMD anunciada por ACPI.
    AmdEmmc,
    Ricoh,
    RicohMmc,
    Jmicron,
    O2(u16),
    Gl9750,
    Gl9755,
    Gl9763e,
    Gl9767,
}

pub const INTEL: u16 = 0x8086;
pub const AMD: u16 = 0x1022;
pub const RICOH: u16 = 0x1180;
pub const JMICRON: u16 = 0x197B;
pub const O2: u16 = 0x1217;
pub const GENESYS: u16 = 0x17A0;
const REALTEK: u16 = 0x10EC;
const ENE: u16 = 0x1524;
const VIA: u16 = 0x1106;

/// El chip y sus rarezas según el identificador.
pub fn identificar(fabricante: u16, aparato: u16, revision: u8) -> (Chip, u32) {
    use rareza::*;
    let intel = ALIMENTACION_INTEL;
    match (fabricante, aparato) {
        // eMMC con motor de cola.
        (INTEL, 0x18db | 0x31cc | 0x9dc4 | 0x34c4 | 0x4b47 | 0x02c4 | 0x4dc4 | 0x98c4 | 0x54c4) => {
            (Chip::Intel { cola: true }, intel | EMMC | HS400_EN_CAPS)
        }
        (INTEL, 0x0f14 | 0x0f50 | 0x2294 | 0x9d2b | 0x19db | 0x0acc | 0x1acc | 0x5acc | 0x0823 | 0x0824 | 0x08e5 | 0x08e6) => {
            (Chip::Intel { cola: false }, intel | EMMC | HS400_EN_CAPS)
        }
        (INTEL, 0x0f15 | 0x2295 | 0x9d2c | 0x0ad0 | 0x1ad0 | 0x5ad0 | 0x31d0 | 0x0821 | 0x0822 | 0x08fa | 0x08fb) => {
            (Chip::Intel { cola: false }, intel | SOLO_SDIO)
        }
        (INTEL, 0x8809 | 0x880a) => (Chip::Intel { cola: false }, SIN_ADMA),
        (INTEL, 0x08a7) => (Chip::Intel { cola: false }, SIN_BIT_ALTA),
        (INTEL, 0x0807 | 0x0808 | 0x084f) => (Chip::Intel { cola: false }, SIN_ADMA | SIN_BIT_ALTA),
        (INTEL, _) => (Chip::Intel { cola: false }, intel),
        (AMD, _) => (Chip::Amd, 0),
        (RICOH, 0x0822) => (Chip::Ricoh, DMA32 | DMA_FORZADO | RELOJ_ANTES | SIN_ADMA),
        (RICOH, 0x0843 | 0xe822 | 0xe823) => (Chip::RicohMmc, DMA32 | RELOJ_ANTES | SIN_ADMA),
        (JMICRON, _) => {
            let vieja = if revision == 0 { DMA32 | REINICIAR_TRAS_CAMBIO } else { 0 };
            (Chip::Jmicron, vieja)
        }
        (O2, d) => (Chip::O2(d), SIN_DDR50),
        (GENESYS, 0x9750) => (Chip::Gl9750, SIN_DDR50 | SIN_SDIO),
        (GENESYS, 0x9755) => (Chip::Gl9755, SIN_DDR50 | SIN_SDIO),
        (GENESYS, 0xe763) => (Chip::Gl9763e, EMMC),
        (GENESYS, 0x9767 | 0x9768) => (Chip::Gl9767, SIN_DDR50 | SIN_SDIO),
        (REALTEK, 0x5250) => (Chip::Generico, DMA32 | SIN_DDR50),
        (ENE, _) => (Chip::Generico, SIN_DMA | ALIMENTACION_DIRECTA | REINICIAR_TRAS_CAMBIO),
        (VIA, 0x95d0) if revision == 0x10 => (Chip::Generico, ESPERA_TRAS_ALIMENTAR),
        _ => (Chip::Generico, 0),
    }
}

// Genesys GL9750: registros de memoria.
const GL9750_ESCRITURA: usize = 0x800;
const GL9750_CFG2: usize = 0x848;
const GL9750_MANEJO: usize = 0x860;
const GL9750_PLL: usize = 0x864;
const GL9750_PLLSSC: usize = 0x86C;
const GL9750_CONTROL: usize = 0x874;
const GL9750_VARIOS: usize = 0x878;
const GL9750_RAFAGA: usize = 0x510;
const GL9750_AFINAR: usize = 0x540;
const GL9750_PARAMETROS: usize = 0x544;
// GL9755: configuración PCI.
const GL9755_ESCRITURA: u32 = 0x800;
const GL9755_PECONF: u32 = 0x44;
const GL9755_CFG2: u32 = 0x48;
const GL9755_PLL: u32 = 0x64;
const GL9755_PLLSSC: u32 = 0x68;
const GL9755_UHS2_PLL: u32 = 0x6C;
const GL9755_SERDES: u32 = 0x70;
const GL9755_VARIOS: u32 = 0x78;
// GL9767.
const GL9767_VHS: u32 = 0x884;
const GL9767_BUZON: u32 = 0x888;
const GL9767_CFG: u32 = 0x8A0;
const GL9767_PWR: u32 = 0x8D0;
const GL9767_SCR: u32 = 0x8E0;
const GL9767_PLL: u32 = 0x938;
const GL9767_PLL2: u32 = 0x93C;
const GL9767_EXPRESS: u32 = 0x940;
const GL9767_OPERACION: usize = 0x508;
const GL9767_RAFAGA: usize = 0x510;
// GL9763E.
const GL9763E_VHS: u32 = 0x884;
const GL9763E_BUZON: u32 = 0x888;
const GL9763E_SCR: u32 = 0x8E0;
const GL9763E_CFG2: u32 = 0x8A4;
const GL9763E_CLKRXDLY: u32 = 0x934;
const GL9763E_MMC: u32 = 0x960;
const GL9763E_ESTROBO: usize = 0x52C;
// O2 Micro: memoria.
const O2_VENDEDOR: usize = 0x110;
const O2_VENDEDOR2: usize = 0x1C8;
const O2_PLL_DLL: usize = 0x1CC;
const O2_VARIOS: usize = 0x1C0;
const O2_EXPRESS: usize = 0x1E0;
const O2_PCIE: usize = 0x54;

fn campo(valor: u32, mascara: u32, v: u32) -> u32 {
    (valor & !mascara) | ((v << mascara.trailing_zeros()) & mascara)
}

impl Ranura {
    fn config(&self) -> Option<Configuracion<'_>> {
        self.pci.as_deref().map(Configuracion::de)
    }

    pub(crate) fn pci_leer(&self, d: u32) -> u32 {
        self.config().and_then(|c| c.leer32(d).ok()).unwrap_or(u32::MAX)
    }

    pub(crate) fn pci_escribir(&self, d: u32, v: u32) {
        if let Some(c) = self.config() {
            let _ = c.escribir32(d, v);
        }
    }

    pub(crate) fn pci_cambiar(&self, d: u32, quitar: u32, poner: u32) {
        let v = self.pci_leer(d);
        self.pci_escribir(d, (v & !quitar) | poner);
    }

    fn pci_cambiar8(&self, d: u32, quitar: u8, poner: u8) {
        if let Some(c) = self.config()
            && let Ok(v) = c.leer8(d)
        {
            let _ = c.escribir8(d, (v & !quitar) | poner);
        }
    }

    fn pci_escribir8(&self, d: u32, v: u8) {
        if let Some(c) = self.config() {
            let _ = c.escribir8(d, v);
        }
    }

    fn pci_cambiar16(&self, d: u32, quitar: u16, poner: u16) {
        if let Some(c) = self.config()
            && let Ok(v) = c.leer16(d)
        {
            let _ = c.escribir16(d, (v & !quitar) | poner);
        }
    }

    /// Abre o cierra la escritura de los registros protegidos de O2.
    fn o2_candado(&self, puesto: bool) {
        self.pci_cambiar8(0xD3, 0x80, if puesto { 0x80 } else { 0 });
    }

    /// La ventana alcanza hasta los registros propios de este chip.
    fn con_propios(&self) -> bool {
        let hace_falta = match self.chip {
            Chip::O2(_) => 0x1E4,
            Chip::Gl9750 => 0x87C,
            Chip::Gl9763e => 0x530,
            Chip::Gl9767 => 0x514,
            _ => 0x100,
        };
        self.r.largo() >= hace_falta
    }

    /// Lo que hay que programar una vez, al tomar el aparato y al despertar.
    pub(crate) fn preparar_chip(&mut self) -> Result<(), Fallo> {
        match self.chip {
            Chip::Jmicron => {
                // Encendido de las salidas de alimentación.
                self.pci_cambiar8(0xAE, 0, 0x47);
                if matches!(self.aparato_pci, 0x2382 | 0x2392) {
                    let v = self.r.leer8(0xC0);
                    self.r.escribir8(0xC0, v | 0x01);
                }
                Ok(())
            }
            Chip::O2(d) => {
                self.preparar_o2(d);
                Ok(())
            }
            Chip::Gl9750 => {
                self.exigir_propios()?;
                self.gl9750_escritura(true);
                let v = self.r.leer32(GL9750_CFG2);
                self.r.escribir32(GL9750_CFG2, campo(v, 0x1F00_0000, 0x1F));
                self.gl9750_escritura(false);
                self.gl9750_ajustar();
                Ok(())
            }
            Chip::Gl9755 => {
                self.preparar_gl9755();
                Ok(())
            }
            Chip::Gl9763e => {
                self.pci_cambiar(GL9763E_VHS, 0x000F_0000, 0x0002_0000);
                self.pci_cambiar(GL9763E_SCR, 0, 1 << 9);
                self.pci_cambiar(GL9763E_MMC, 1 << 3, 0);
                self.pci_cambiar(GL9763E_CFG2, 0x1FF8_0000, 0x54 << 19);
                self.pci_cambiar(GL9763E_CLKRXDLY, 0xF000_0000, 0x5 << 28);
                self.pci_cambiar(GL9763E_VHS, 0x000F_0000, 0);
                Ok(())
            }
            Chip::Gl9767 => {
                self.exigir_propios()?;
                self.gl9767_ajustar();
                self.gl9767_escritura(true);
                self.pci_cambiar(GL9767_PWR, 0, 0xF | (0x7 << 12) | (0x3 << 28));
                self.pci_cambiar(
                    GL9767_SCR,
                    (1 << 16) | (1 << 17) | (1 << 30),
                    (1 << 6) | (1 << 7) | (1 << 9) | (1 << 10) | (1 << 21),
                );
                self.pci_cambiar(GL9767_EXPRESS, (1 << 2) | (1 << 3), 0);
                self.gl9767_escritura(false);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn exigir_propios(&self) -> Result<(), Fallo> {
        if self.con_propios() {
            Ok(())
        } else {
            Err(Fallo::protocolo("la ventana de registros es más chica que la de este chip"))
        }
    }

    /// La eMMC del GL9763E admite cola si el firmware no la desactivó.
    pub(crate) fn gl9763e_con_cola(&self) -> bool {
        let v = self.pci_leer(GL9763E_BUZON);
        v & (1 << 19) == 0 && v & (1 << 7) != 0
    }

    /// Lo que un reinicio del controlador borra.
    pub(crate) fn tras_reinicio(&mut self) {
        match self.chip {
            Chip::Gl9750 if self.con_propios() => self.gl9750_ajustar(),
            Chip::Gl9767 if self.con_propios() => self.gl9767_ajustar(),
            _ => {}
        }
    }

    fn preparar_o2(&mut self, aparato: u16) {
        match aparato {
            0x8220 | 0x8221 | 0x8320 | 0x8321 => {
                self.o2_candado(false);
                self.pci_escribir8(0xEE, 0x08);
                self.pci_cambiar8(0xEC, 0, 0x20);
                self.pci_cambiar8(0xE0, 0, 0x01);
                self.pci_escribir8(0xE0, 0x73);
                self.pci_escribir8(0xE2, 0x39);
                self.pci_escribir8(0xE7, 0x08);
                self.pci_cambiar8(0xF1, 0, 0x08);
                self.o2_candado(true);
            }
            0x8420 | 0x8421 | 0x8520 => {
                self.o2_candado(false);
                if aparato == 0x8520 && matches!(self.pci_leer(0xDC) >> 24, 0x11 | 0x12) {
                    self.pci_cambiar(0x304, 0xFFFF_0000, 0x2510_0000);
                    self.pci_cambiar(0x3E4, 0, 1 << 22);
                    self.pci_escribir8(0x300, 0x44);
                } else {
                    // La luz de actividad.
                    self.pci_cambiar(0xDC, 1 << 13, 0);
                    self.pci_cambiar(0xD4, 0, 1 << 6);
                    self.pci_cambiar(0x328, 0xFF00, 0x07E0_C800);
                    self.pci_cambiar(0xEC, 0, 0x3);
                    self.pci_cambiar(0x304, 0x1F3F_070E, 0x1827_0106);
                    self.pci_cambiar(0x330, 0xE0, 0);
                    if aparato == 0x8520 {
                        self.preparar_o2_fujin2();
                    }
                }
                self.o2_candado(true);
                self.o2_multibloque_con_cmd12();
                if aparato == 0x8520 && self.con_propios() {
                    let v = self.r.leer32(O2_VENDEDOR2);
                    self.r.escribir32(O2_VENDEDOR2, v | (1 << 12));
                }
            }
            0x8620 | 0x8621 => {
                self.o2_candado(false);
                if self.pci_leer(0x304) & 0xFF00_0000 == 0x0100_0000 {
                    self.pci_cambiar(0x304, 0xFFFF_0000, 0x1F34_0000);
                } else {
                    self.pci_cambiar(0x304, 0xFFFF_0000, 0x2510_0000);
                    self.pci_cambiar(0x3E4, 0, 1 << 22);
                }
                self.pci_escribir8(0x300, 0x55);
                // El antirrebote de la detección.
                self.pci_cambiar(0xF0, 0x0018_0000, 0x0018_0000);
                self.pci_escribir(0x324, 1);
                self.o2_candado(true);
                self.o2_multibloque_con_cmd12();
                // Seabird0: una eMMC soldada a 1,8 V.
                if aparato == 0x8620 && self.pci_leer(0x308) & (1 << 4) != 0 {
                    self.rarezas |= rareza::EMMC;
                    self.solo_180 = true;
                    self.pci_escribir(0x324, 3);
                }
            }
            0x9860..=0x9863 => {
                self.o2_candado(false);
                self.pci_cambiar16(0x444, 0x0700, 1 << 9);
                self.pci_cambiar16(0x508, 0x001C, 1 << 3);
                if let Some(c) = self.config() {
                    let _ = c.escribir16(0x304, 0x0025);
                }
                self.pci_cambiar(0x354, 0x00F0_00FF, 0x00B0_003B);
                self.o2_candado(true);
            }
            _ => {}
        }
    }

    fn preparar_o2_fujin2(&self) {
        self.pci_cambiar(0x88, (1 << 12) | (1 << 13) | (1 << 14), 0);
        self.pci_cambiar(0x64, (1 << 19) | (1 << 11), 1 << 10);
        self.pci_cambiar(0xD4, 0, 1 << 4);
        self.pci_escribir(0x350, 0x0000_2492);
        self.pci_cambiar(0x68, 3 << 12, 0);
        self.pci_cambiar(0x334, 0x01FE, 0x00CC);
        self.pci_cambiar(0x300, 0x00FF, 0x0066);
        self.pci_cambiar(0x35C, 0x00FC, 0x0084);
        self.pci_cambiar(0x3E0, (1 << 21) | (1 << 30), 0);
        self.pci_cambiar(0xE0, 0xF000_0000, 0x3000_0000);
        self.pci_cambiar(0xFC, 0x000F_0000, 0x0008_0000);
    }

    fn o2_multibloque_con_cmd12(&mut self) {
        if self.con_propios() && self.r.leer32(O2_VENDEDOR) & 1 != 0 {
            self.siempre_cmd12 = true;
        }
    }

    fn o2_moderno(d: u16) -> bool {
        matches!(d, 0x8420 | 0x8421 | 0x8520 | 0x8620 | 0x8621)
    }

    /// Arranca el PLL propio de O2 y espera la detección de tarjeta.
    pub(crate) fn o2_reloj_interno(&mut self) {
        if !self.con_propios() {
            return;
        }
        let mut v = self.r.leer32(O2_PLL_DLL);
        self.r.escribir32(O2_PLL_DLL, v | (1 << 12));
        espera::pausa_us(1);
        v &= !(1 << 12);
        self.r.escribir32(O2_PLL_DLL, v);
        self.r.escribir32(O2_PLL_DLL, v | (1 << 18));
        if espera::hasta(20_000, || self.r.leer32(O2_PLL_DLL) & (1 << 14) != 0) {
            espera::pausa_us(1);
            self.o2_deteccion_estable();
        }
        self.r.cambiar32(O2_PLL_DLL, 1 << 18, 0);
    }

    fn o2_deteccion_estable(&self) {
        let _ = espera::hasta(50_000, || {
            let e = self.r.leer32(reg::ESTADO);
            (e & estado::TARJETA != 0) == (e & estado::DETECCION_NIVEL != 0)
        });
    }

    /// En O2 la detección necesita el PLL andando.
    pub(crate) fn o2_antes_de_detectar(&mut self) {
        if matches!(self.chip, Chip::O2(0x8620 | 0x8621 | 0x9860..=0x9863)) && self.con_propios() {
            if self.r.leer32(O2_PLL_DLL) & (1 << 14) == 0 {
                self.o2_reloj_interno();
            } else {
                self.o2_deteccion_estable();
            }
        }
    }

    /// Ajustes de PLL antes de poner el divisor para `hz`.
    pub(crate) fn antes_del_reloj(&mut self, hz: u32) {
        match self.chip {
            Chip::O2(d) => {
                self.o2_candado(false);
                let gg8 = matches!(d, 0x9860..=0x9863);
                let (rapido, normal) = if gg8 { (0x2C50_0000, 0x2520_0000) } else { (0x2C28_0000, 0x2510_0000) };
                let base = if self.modo == Modo::Sdr104 && hz >= 200_000_000 { rapido } else { normal };
                if self.pci_leer(0x304) & 0xFFFF_0000 != base {
                    self.pci_cambiar(0x304, 0xFFFF_0000, base);
                }
                self.pci_cambiar(0x354, (1 << 16) | (0xF << 20), 0);
                self.o2_candado(true);
            }
            Chip::Gl9750 if self.con_propios() => {
                self.gl9750_escritura(true);
                self.r.cambiar32(GL9750_PLL, (1 << 15) | (1 << 31), 0);
                self.gl9750_escritura(false);
            }
            Chip::Gl9755 => {
                self.gl9755_escritura(true);
                self.pci_cambiar(GL9755_PLL, (1 << 15) | (1 << 31), 0);
                self.gl9755_escritura(false);
            }
            Chip::Gl9767 => {
                // Sin negociación de bajo consumo mientras se toca el PLL.
                self.gl9767_escritura(true);
                self.pci_cambiar(GL9767_CFG, 0, 1 << 12);
                self.pci_cambiar(GL9767_PLL, (1 << 16) | (1 << 19), 0);
                self.gl9767_escritura(false);
            }
            _ => {}
        }
    }

    /// El PLL con espectro ensanchado de Genesys para 50, 100 y 200 MHz.
    pub(crate) fn pll_para(&mut self, hz: u32) {
        let ultra = self.modo == Modo::Sdr104 && hz >= 200_000_000;
        let (paso, ppm, ldiv, pdiv) = match hz {
            _ if ultra => (0xF, 0x5A1D, 0x246, 0x0),
            100_000_000 => (0xE, 0x51EC, 0x244, 0x1),
            50_000_000 => (0xE, 0x51EC, 0x244, 0x3),
            _ => return,
        };
        match self.chip {
            Chip::Gl9750 if self.con_propios() => {
                self.gl9750_escritura(true);
                let ensancha = self.r.leer32(GL9750_VARIOS) & (1 << 26) == 0;
                let pll = self.r.leer32(GL9750_PLL);
                let ssc = self.r.leer32(GL9750_PLLSSC);
                self.r.escribir32(GL9750_PLLSSC, campo(ssc, 0xFFFF_0000, ppm));
                let pll = campo(campo(pll, 0x1F00_0000, paso), 1 << 31, u32::from(ensancha));
                self.r.escribir32(GL9750_PLL, pll);
                let pll = campo(campo(campo(pll, 0x3FF, ldiv), 0x7000, pdiv), 1 << 15, 1);
                self.r.escribir32(GL9750_PLL, pll);
                self.gl9750_escritura(false);
                espera::pausa_ms(1);
            }
            Chip::Gl9755 => {
                self.gl9755_escritura(true);
                let ensancha = self.pci_leer(GL9755_VARIOS) & (1 << 26) == 0;
                let pll = self.pci_leer(GL9755_PLL);
                let ssc = self.pci_leer(GL9755_PLLSSC);
                self.pci_escribir(GL9755_PLLSSC, campo(ssc, 0xFFFF, ppm));
                let pll = campo(campo(pll, 0x1F00_0000, paso), 1 << 31, u32::from(ensancha));
                self.pci_escribir(GL9755_PLL, pll);
                let pll = campo(campo(campo(pll, 0x3FF, ldiv), 0x7000, pdiv), 1 << 15, 1);
                self.pci_escribir(GL9755_PLL, pll);
                self.gl9755_escritura(false);
                espera::pausa_ms(1);
            }
            Chip::Gl9767 if ultra => {
                self.gl9767_escritura(true);
                let ensancha = self.pci_leer(GL9767_BUZON) & (1 << 1) != 0;
                let pll = self.pci_leer(GL9767_PLL);
                let ssc = self.pci_leer(GL9767_PLL2);
                self.pci_escribir(GL9767_PLL2, campo(ssc, 0xFFFF_0000, 0xF5C3));
                let pll = campo(campo(pll, 0x1F00_0000, 0x1F), 1 << 19, u32::from(ensancha));
                self.pci_escribir(GL9767_PLL, pll);
                let pll = campo(campo(campo(pll, 0x3FF, 0x246), 0xF000, 0), 1 << 16, 1);
                self.pci_escribir(GL9767_PLL, pll);
                self.gl9767_escritura(false);
                espera::pausa_ms(1);
            }
            _ => {}
        }
    }

    pub(crate) fn despues_del_reloj(&mut self) {
        if self.chip == Chip::Gl9767 {
            self.gl9767_escritura(true);
            self.pci_cambiar(GL9767_CFG, 1 << 12, 0);
            self.gl9767_escritura(false);
        }
    }

    /// El O2 usa su propio arranque del reloj; `true` si ya lo encendió.
    pub(crate) fn encender_reloj_propio(&mut self, divisor: u16) -> bool {
        if !matches!(self.chip, Chip::O2(_)) || !self.con_propios() {
            return false;
        }
        let v = divisor | reloj::INTERNO;
        self.r.escribir16(reg::RELOJ, v);
        self.o2_reloj_interno();
        if self.r.leer32(reg::ESTADO) & estado::TARJETA != 0 {
            self.r.escribir16(reg::RELOJ, v | reloj::TARJETA);
        }
        true
    }

    /// Lo que el regulador tarda en este chip al pasar a 1,8 V.
    pub(crate) fn espera_de_voltaje(&self) -> u64 {
        match self.chip {
            Chip::Gl9750 | Chip::Gl9755 | Chip::Gl9763e => 100,
            _ => 5,
        }
    }

    pub(crate) fn estrobo_mejorado(&mut self, si: bool) {
        let bit = |d: usize, b: u32, r: &controlador::pci::Registros| {
            let v = r.leer32(d);
            r.escribir32(d, if si { v | b } else { v & !b });
        };
        match self.chip {
            Chip::Intel { .. } => bit(0x78, 1, &self.r),
            Chip::Gl9763e if self.con_propios() => bit(GL9763E_ESTROBO, 1 << 8, &self.r),
            _ => {}
        }
    }

    fn gl9750_escritura(&self, si: bool) {
        self.r.cambiar32(GL9750_ESCRITURA, 1, u32::from(si));
    }

    fn gl9750_ajustar(&mut self) {
        self.gl9750_escritura(true);
        self.r.cambiar32(GL9750_RAFAGA, 0x3_0000, 0);
        let manejo = self.r.leer32(GL9750_MANEJO);
        let manejo = campo(campo(manejo, 0xFFF, 0xFFF), 0x0C00_0000, 0x3);
        let fuera = (1 << 29) | (1 << 31) | (1 << 24) | (1 << 25) | (1 << 28) | (1 << 30);
        self.r.escribir32(GL9750_MANEJO, (manejo & !fuera) | (1 << 31));
        self.r.cambiar32(GL9750_CONTROL, 0xC0, 0xC0);
        // Retardos de transmisión y sin invertir la recepción.
        let pll = self.r.leer32(GL9750_PLL);
        self.r.escribir32(GL9750_PLL, campo(campo(pll, 1 << 23, 1), 0x70_0000, 0));
        let varios = self.r.leer32(GL9750_VARIOS);
        self.r.escribir32(GL9750_VARIOS, campo(campo(varios, (1 << 2) | (1 << 3), 0), 0x70, 0x5));
        self.r.cambiar16(reg::CONTROL2, reg::control2::AFINADO, 0);
        let control = self.r.leer32(GL9750_AFINAR);
        let control = campo(campo(control, 1 << 16, 1), 0x18_0000, 0x2);
        let parametros = self.r.leer32(GL9750_PARAMETROS);
        self.r.escribir32(GL9750_AFINAR, control | (1 << 4));
        self.r.escribir32(GL9750_PARAMETROS, campo(parametros, 0x7, 0x1));
        self.r.escribir32(GL9750_AFINAR, control & !(1 << 4));
        self.r.cambiar16(reg::CONTROL2, reg::control2::AFINADO, 0);
        self.gl9750_escritura(false);
    }

    /// Invierte o no el muestreo de recepción del GL9750.
    pub(crate) fn gl9750_invertir(&mut self, si: bool) {
        if !self.con_propios() {
            return;
        }
        self.gl9750_escritura(true);
        self.r.cambiar32(GL9750_VARIOS, 1 << 3, if si { 1 << 3 } else { 0 });
        self.gl9750_escritura(false);
    }

    fn gl9755_escritura(&self, si: bool) {
        self.pci_cambiar(GL9755_ESCRITURA, 1, u32::from(si));
    }

    fn preparar_gl9755(&mut self) {
        self.gl9755_escritura(true);
        self.pci_cambiar(GL9755_PECONF, (0x7 << 12) | (1 << 29), 0);
        self.pci_cambiar(GL9755_SERDES, 1 << 19, 0);
        self.pci_cambiar(GL9755_CFG2, 0x1F00_0000, 0x1F00_0000);
        let s = self.pci_leer(GL9755_SERDES);
        let s = campo(campo(campo(campo(campo(s, 0x0F00_0000, 0xC), 0xF000_0000, 0xF), 0x7, 0x3), 1 << 3, 0), 0xF0, 0xB);
        self.pci_escribir(GL9755_SERDES, s);
        let p = self.pci_leer(GL9755_UHS2_PLL);
        self.pci_escribir(GL9755_UHS2_PLL, campo(campo(campo(p, 0x300, 0), 1 << 18, 1), 1 << 27, 1));
        let ssc = self.pci_leer(GL9755_PLLSSC);
        let ssc = campo(campo(campo(campo(ssc, 1 << 24, 1), 1 << 27, 1), 0x3000_0000, 0), 0xC000_0000, 0x3);
        self.pci_escribir(GL9755_PLLSSC, ssc);
        self.gl9755_escritura(false);
    }

    fn gl9767_escritura(&self, si: bool) {
        self.pci_cambiar(GL9767_VHS, 0x000F_0000, if si { 0x0002_0000 } else { 0 });
    }

    fn gl9767_ajustar(&mut self) {
        self.r.cambiar32(GL9767_RAFAGA, 1 << 8, 0);
        self.r.cambiar32(GL9767_OPERACION, 1, 0);
        // Antirrebote: corto al meter, largo al sacar.
        let (rebote, escala) = if self.r.leer32(reg::ESTADO) & estado::TARJETA != 0 { (0x05, 0x2) } else { (0x3F, 0x3) };
        let v = self.r.leer32(GL9767_OPERACION);
        self.r.escribir32(GL9767_OPERACION, campo(campo(v, 0x3F_0000, rebote), 0xC0_0000, escala));
    }

    /// Pasa una SD Express a PCIe en los O2 GG8.
    pub(crate) fn express_o2(&mut self, senal_120: bool) -> Result<bool, Fallo> {
        if !matches!(self.chip, Chip::O2(0x9860..=0x9863)) || !self.con_propios() {
            return Ok(false);
        }
        self.r.escribir16(reg::RELOJ, 0);
        let vdd2: u8 = if senal_120 { 0x10 | 0x80 } else { 0x10 | 0xA0 };
        let v = self.r.leer8(reg::ALIMENTACION) & 0x0F;
        self.r.escribir8(reg::ALIMENTACION, v | vdd2);
        self.o2_candado(false);
        let lista = espera::hasta(30_000, || self.r.leer8(O2_EXPRESS) & 1 == 0);
        if lista {
            self.r.cambiar16(O2_PCIE, 0, 1 << 8);
        } else {
            self.r.escribir8(reg::ALIMENTACION, v);
            self.pci_cambiar16(0x444, 1 << 11, 0);
        }
        self.o2_candado(true);
        Ok(lista)
    }

    /// Prepara la afinación de O2: fuerza L0, fija la fase y espera el DLL.
    pub(crate) fn o2_antes_de_afinar(&mut self, rapido: bool) -> Result<(), Fallo> {
        let Chip::O2(d) = self.chip else {
            return Ok(());
        };
        self.exigir_propios()?;
        self.r.cambiar16(O2_VARIOS, 0, 0x2);
        if Ranura::o2_moderno(d) {
            self.r.cambiar16(reg::RELOJ, reloj::TARJETA, 0);
            if rapido {
                self.o2_candado(false);
                self.pci_cambiar(0x354, (1 << 16) | (0xF << 20), (1 << 16) | (0x9 << 20));
                self.o2_candado(true);
            }
            self.r.cambiar16(reg::RELOJ, 0, reloj::TARJETA);
        }
        let _ = espera::hasta(5_000, || self.r.leer32(O2_PLL_DLL) & (1 << 11) != 0);
        if !espera::hasta(1_000_000, || self.r.leer32(O2_PLL_DLL) & (1 << 11) == 0) && !self.o2_recuperar_dll() {
            return Err(Fallo::protocolo("el DLL del O2 no se estabiliza"));
        }
        self.r.cambiar16(O2_VENDEDOR, 1 << 4, 0);
        Ok(())
    }

    fn o2_recuperar_dll(&mut self) -> bool {
        self.o2_candado(false);
        let mut bien = false;
        for base in [0x2B1C_0000u32, 0x2C1A_0000, 0x371B_0000, 0x3510_0000] {
            self.r.escribir8(reg::RELOJ, 0);
            self.r.cambiar32(O2_PLL_DLL, 0, 1 << 12);
            self.pci_cambiar(0x3E4, 0, 1 << 22);
            self.pci_cambiar(0x304, 0xFFFF_0000, base);
            self.r.escribir8(reg::RELOJ, reloj::INTERNO as u8);
            self.o2_antes_de_detectar();
            if self.r.leer32(reg::ESTADO) & estado::TARJETA == 0 {
                break;
            }
            espera::pausa_ms(5);
            if espera::hasta(1_000_000, || self.r.leer32(O2_PLL_DLL) & (1 << 11) == 0) {
                self.r.escribir8(reg::RELOJ, (reloj::INTERNO | reloj::TARJETA) as u8);
                bien = true;
                break;
            }
        }
        self.o2_candado(true);
        bien
    }

    pub(crate) fn o2_despues_de_afinar(&mut self) {
        if matches!(self.chip, Chip::O2(_)) && self.con_propios() {
            self.r.cambiar16(O2_VARIOS, 0x2, 0);
        }
    }

    // Afinación manual de AMD para HS200 (configuración PCI).

    /// Reinicia el circuito de muestreo.
    pub(crate) fn amd_reiniciar_muestreo(&mut self) {
        use crate::registros::control2;
        self.r.cambiar16(reg::CONTROL2, 0, control2::PREFIJADOS | control2::AFINAR);
        self.r.cambiar16(reg::CONTROL2, control2::AFINAR, 0);
    }

    pub(crate) fn amd_fase(&mut self, fase: u32) {
        self.pci_cambiar(0xB8, 0x1F, 0x1_0800 | (fase << 1));
    }

    pub(crate) fn amd_afinacion_manual(&mut self) {
        self.pci_cambiar(0xD0, 0, 0x30);
    }

    /// Reinicia y enciende el DLL de HS400 de la eMMC de AMD.
    pub(crate) fn amd_dll(&mut self) {
        if self.r.largo() < 0x90C {
            return;
        }
        self.r.escribir32(0x908, 0x4000_3210);
        espera::pausa_us(20);
        self.r.escribir32(0x908, 0x4003_3210);
    }
}
