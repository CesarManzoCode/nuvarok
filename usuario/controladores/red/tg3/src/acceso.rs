//! Cómo se llega a lo que tiene el chip: registros, memoria interna, buzones,
//! APE, NVRAM y el PHY por MDIO.

use alloc::format;

use biblioteca::Aparato;
use controlador::pci::Registros;
use controlador::{Con, Fallo, espera};

use crate::ident::{Asic, Chip};
use crate::regs::*;

pub struct Acceso {
    pub regs: Registros,
    /// Registros del procesador de gestión, si el chip lo tiene.
    pub ape: Option<Registros>,
    pub aparato: Aparato,
    pub chip: Chip,
    /// Número de función PCI (puertos dobles y cuádruples).
    pub funcion: u32,
    pub phy_dir: u32,
    pub mi_modo: u32,
    /// El bus es PCI Express.
    pub pcie: bool,
    latido: u32,
}

impl Acceso {
    pub fn nuevo(regs: Registros, ape: Option<Registros>, aparato: Aparato, chip: Chip, pcie: bool) -> Acceso {
        Acceso { regs, ape, aparato, chip, funcion: 0, phy_dir: 1, mi_modo: if chip.cpmu() { MI_MODE_500KHZ } else { MI_MODE_BASE }, pcie, latido: 0 }
    }

    pub fn leer(&self, r: usize) -> u32 {
        self.regs.leer32(r)
    }

    pub fn escribir(&self, r: usize, v: u32) {
        self.regs.escribir32(r, v)
    }

    pub fn poner(&self, r: usize, bits: u32) {
        self.escribir(r, self.leer(r) | bits)
    }

    pub fn quitar(&self, r: usize, bits: u32) {
        self.escribir(r, self.leer(r) & !bits)
    }

    /// Escribe, hace llegar y espera lo que pide el chip.
    pub fn fijar(&self, r: usize, v: u32, us: u64) {
        self.escribir(r, v);
        let _ = self.leer(r);
        espera::pausa_us(us);
    }

    pub fn config_leer(&self, d: u32) -> Result<u32, Fallo> {
        self.aparato.config_leer(d, 4).map(|v| v as u32).con(&format!("AparatoConfigLeer({:#x})", d))
    }

    pub fn config_escribir(&self, d: u32, v: u32) -> Result<(), Fallo> {
        self.aparato.config_escribir(d, 4, u64::from(v)).con(&format!("AparatoConfigEscribir({:#x})", d))
    }

    /// Un registro por la ventana de configuración (sirve aunque la memoria del
    /// chip no responda).
    pub fn indirecto_escribir(&self, r: u32, v: u32) {
        let _ = self.config_escribir(PCI_REG_BASE, r);
        let _ = self.config_escribir(PCI_REG_DATA, v);
    }

    pub fn sram_escribir(&self, d: u32, v: u32) {
        let _ = self.config_escribir(PCI_MEM_WIN_BASE, d);
        let _ = self.config_escribir(PCI_MEM_WIN_DATA, v);
        let _ = self.config_escribir(PCI_MEM_WIN_BASE, 0);
    }

    pub fn sram_leer(&self, d: u32) -> u32 {
        let _ = self.config_escribir(PCI_MEM_WIN_BASE, d);
        let v = self.config_leer(PCI_MEM_WIN_DATA).unwrap_or(u32::MAX);
        let _ = self.config_escribir(PCI_MEM_WIN_BASE, 0);
        v
    }

    /// Escribe un buzón. El BCM5906 los tiene en otra ventana y el 5700 pierde
    /// la primera escritura de los de envío.
    pub fn buzon(&self, b: usize, v: u32) {
        let base = if self.chip.asic == Asic::A5906 { MBOX_5906 } else { 0 };
        let r = base + b + 4;
        self.escribir(r, v);
        if self.chip.asic == Asic::A5700 {
            self.escribir(r, v);
        }
        if !self.pcie {
            let _ = self.leer(r);
        }
    }

    // ---- APE ----

    fn ape_leer(&self, r: usize) -> u32 {
        self.ape.as_ref().map_or(0, |a| a.leer32(r))
    }

    fn ape_escribir(&self, r: usize, v: u32) {
        if let Some(a) = &self.ape {
            a.escribir32(r, v);
        }
    }

    /// El firmware de gestión está corriendo.
    pub fn ape_presente(&self) -> bool {
        self.ape.is_some() && self.ape_leer(APE_SEG_SIG) == APE_SIG_MAGIC
    }

    fn ape_cerrojo(&self, numero: usize, tomar: bool) -> bool {
        if self.ape.is_none() {
            return true;
        }
        // Los de PHY se piden como controlador; los demás, por función.
        let bit = if numero != 1 && numero != 4 || self.funcion == 0 { APE_LOCK_DRIVER } else { 1 << self.funcion };
        let (pedir, concedido) = if self.chip.asic == Asic::A5761 {
            (APE_LOCK_REQ, APE_LOCK_GRANT)
        } else {
            (APE_PER_LOCK_REQ, APE_PER_LOCK_GRANT)
        };
        let d = 4 * numero;
        if !tomar {
            self.ape_escribir(concedido + d, bit);
            return true;
        }
        self.ape_escribir(pedir + d, bit);
        let bien = espera::hasta(1000, || self.ape_leer(concedido + d) == bit);
        if !bien {
            // Se retira el pedido.
            self.ape_escribir(concedido + d, bit);
        }
        bien
    }

    /// Toma el cerrojo compartido con la gestión; 1 = GRC, 4 = memoria.
    pub fn ape_tomar(&self, numero: usize) -> bool {
        self.ape_cerrojo(numero, true)
    }

    pub fn ape_soltar(&self, numero: usize) {
        self.ape_cerrojo(numero, false);
    }

    fn cerrojo_phy(&self) -> usize {
        match self.funcion {
            0 => 0,
            1 => 2,
            2 => 3,
            _ => 5,
        }
    }

    /// Le cuenta a la gestión que el controlador arranca o se va.
    pub fn ape_estado(&mut self, arranca: bool) {
        if !self.ape_presente() {
            return;
        }
        let evento = if arranca {
            self.latido = self.latido.wrapping_add(1);
            self.ape_escribir(APE_HOST_HEARTBEAT, self.latido);
            self.ape_escribir(APE_HOST_SEG_SIG, 0x484f_5354);
            self.ape_escribir(APE_HOST_SEG_LEN, 0x20);
            self.ape_escribir(APE_HOST_INIT_COUNT, self.ape_leer(APE_HOST_INIT_COUNT).wrapping_add(1));
            self.ape_escribir(APE_HOST_BEHAVIOR, 1);
            self.ape_escribir(APE_HOST_HEARTBEAT_MS, 5000);
            self.ape_escribir(APE_HOST_DRVR_STATE, 1);
            0x0001_0000
        } else {
            self.ape_escribir(APE_HOST_DRVR_STATE, 2);
            0x0002_0000
        };
        if self.ape_leer(APE_FW_STATUS) & APE_FW_READY == 0 {
            return;
        }
        if !espera::hasta(20_000, || self.ape_leer(APE_EVENT_STATUS) & APE_PENDIENTE == 0) {
            return;
        }
        // Estado que cambia, avisado por el controlador.
        self.ape_escribir(APE_EVENT_STATUS, evento | 0x10 | 0x500 | APE_PENDIENTE);
        self.ape_escribir(APE_EVENT, 1);
    }

    pub fn ape_latido(&mut self) {
        if self.ape.is_some() {
            self.latido = self.latido.wrapping_add(1);
            self.ape_escribir(APE_HOST_HEARTBEAT, self.latido);
        }
    }

    // ---- NVRAM ----

    /// Cuatro bytes de la NVRAM o EEPROM en `d`, como quedan en el registro.
    pub fn nvram_leer(&self, d: u32) -> Result<u32, Fallo> {
        if self.chip.viejo() && self.leer(NVRAM_SWARB) == 0 {
            let base = self.leer(GRC_EEPROM_ADDR) & !(0xffff | 0x1c00_0000 | 0x8000_0000);
            // Leer, empezar.
            self.escribir(GRC_EEPROM_ADDR, base | (d & 0xffff) | 0x8000_0000 | 0x0200_0000);
            espera::exigir("que la EEPROM conteste", 100_000, || self.leer(GRC_EEPROM_ADDR) & 0x4000_0000 != 0)?;
            return Ok(self.leer(GRC_EEPROM_DATA).swap_bytes());
        }
        self.escribir(NVRAM_SWARB, SWARB_REQ1);
        let tomado = espera::hasta(100_000, || self.leer(NVRAM_SWARB) & SWARB_GNT1 != 0);
        if !tomado {
            self.escribir(NVRAM_SWARB, SWARB_CLR1);
            return Err(Fallo::plazo("tomar el árbitro de la NVRAM"));
        }
        if self.chip.g5750() {
            self.poner(NVRAM_ACCESS, 1);
        }
        self.escribir(NVRAM_ADDR, d);
        self.fijar(NVRAM_CMD, NVRAM_GO | NVRAM_FIRST_LAST | NVRAM_DONE, 10);
        let bien = espera::hasta(100_000, || self.leer(NVRAM_CMD) & NVRAM_DONE != 0);
        let v = self.leer(NVRAM_RDDATA);
        if self.chip.g5750() {
            self.quitar(NVRAM_ACCESS, 1);
        }
        self.escribir(NVRAM_SWARB, SWARB_CLR1);
        if !bien {
            return Err(Fallo::plazo(&format!("leer la NVRAM en {:#x}", d)));
        }
        Ok(v)
    }

    // ---- MDIO ----

    fn mi(&self, orden: u32) -> Option<u32> {
        self.ape_tomar(self.cerrojo_phy());
        self.fijar(MAC_MI_COM, orden | MI_START, 10);
        let bien = espera::hasta(5000, || self.leer(MAC_MI_COM) & MI_START == 0);
        espera::pausa_us(5);
        let v = self.leer(MAC_MI_COM);
        self.ape_soltar(self.cerrojo_phy());
        bien.then_some(v)
    }

    pub fn phy_leer(&self, reg: u32) -> Option<u16> {
        let v = self.mi((self.phy_dir & 0x1f) << 21 | (reg & 0x1f) << 16 | MI_READ)?;
        (v & MI_READ_FAILED == 0).then_some(v as u16)
    }

    pub fn phy_escribir(&self, reg: u32, v: u16) -> bool {
        self.mi((self.phy_dir & 0x1f) << 21 | (reg & 0x1f) << 16 | MI_WRITE | u32::from(v)).is_some()
    }

    /// Un registro del procesador de señal del PHY.
    pub fn dsp_escribir(&self, reg: u16, v: u16) {
        self.phy_escribir(0x17, reg);
        self.phy_escribir(0x15, v);
    }
}
