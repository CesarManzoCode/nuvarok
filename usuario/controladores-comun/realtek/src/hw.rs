//! Acceso a los registros del chip y a lo que hay detrás de ellos: las ventanas
//! ERI, OCP (MAC y PHY), EPHY, CSI, el PHY por `PHYAR` y el canal con el
//! firmware de gestión (DASH).
//!
//! Toda espera lleva plazo. Una que vence no detiene el arranque (el chip suele
//! seguir): queda contada con su nombre para mostrarla.

use core::cell::Cell;

use biblioteca::Aparato;
use controlador::pci::capacidades::id;
use controlador::pci::{Capacidades, Registros};
use controlador::espera;

use crate::version::{Gen, Mdio, Version};

pub const IDR0: usize = 0x00;
pub const MAR0: usize = 0x08;
pub const CONTADORES_BAJO: usize = 0x10;
pub const CONTADORES_ALTO: usize = 0x14;
pub const TNPDS: usize = 0x20;
pub const CHIP_CMD: usize = 0x37;
pub const TX_POLL: usize = 0x38;
pub const INTR_MASK: usize = 0x3c;
pub const INTR_STATUS: usize = 0x3e;
/// En los de 2,5 Gbit/s y más son de 32 bits y están en otro sitio.
pub const INTR_MASK_125: usize = 0x38;
pub const INTR_STATUS_125: usize = 0x3c;
pub const TX_POLL_125: usize = 0x90;
pub const IMR_VEC_BORRAR: usize = 0x0d00;
pub const ISR_VEC: usize = 0x0d04;
pub const IMR_VEC_PONER: usize = 0x0d0c;
pub const INT_CFG0_125: usize = 0x34;
pub const INT_CFG1_125: usize = 0x7a;
pub const TX_CONFIG: usize = 0x40;
pub const RX_CONFIG: usize = 0x44;
pub const CFG9346: usize = 0x50;
pub const CONFIG1: usize = 0x52;
pub const CONFIG2: usize = 0x53;
pub const CONFIG3: usize = 0x54;
pub const CONFIG4: usize = 0x55;
pub const CONFIG5: usize = 0x56;
pub const PHYAR: usize = 0x60;
pub const CSIDR: usize = 0x64;
pub const CSIAR: usize = 0x68;
pub const PHY_STATUS: usize = 0x6c;
pub const PMCH: usize = 0x6f;
pub const ERIDR: usize = 0x70;
pub const ERIAR: usize = 0x74;
pub const EPHYAR: usize = 0x80;
pub const OCPDR: usize = 0xb0;
pub const OCPAR: usize = 0xb4;
pub const GPHY_OCP: usize = 0xb8;
pub const DLLPR: usize = 0xd0;
pub const DBG_REG: usize = 0xd1;
pub const MCU: usize = 0xd3;
pub const DESC_TIPO_125: usize = 0xd8;
pub const RX_MAX_SIZE: usize = 0xda;
pub const EFUSEAR: usize = 0xdc;
pub const C_PLUS_CMD: usize = 0xe0;
pub const INTR_MITIGATE: usize = 0xe2;
pub const RDSAR: usize = 0xe4;
pub const MAX_TX_PACKET: usize = 0xec;
pub const MISC: usize = 0xf0;
pub const MISC_1: usize = 0xf2;
pub const TX_CONFIG_V2: usize = 0x60b0;

pub const CMD_PARAR: u8 = 0x80;
pub const CMD_REINICIO: u8 = 0x10;
pub const CMD_RX: u8 = 0x08;
pub const CMD_TX: u8 = 0x04;
pub const CFG_ABRIR: u8 = 0xc0;
pub const CFG_CERRAR: u8 = 0x00;
pub const MCU_OOB: u8 = 1 << 7;
pub const MCU_COLAS_VACIAS: u8 = 3 << 4;
pub const MCU_LISTA_ENLACES: u8 = 1 << 1;
pub const MISC_COMPUERTA_RX: u32 = 1 << 19;

const BANDERA: u32 = 1 << 31;
const OCP_PHY_BASE: u16 = 0xa400;
const ERI_EXGMAC: u32 = 0;
/// El canal con el firmware de gestión de la placa (DASH).
const ERI_OOB: u32 = 2 << 16;

/// El chip visto desde sus registros.
pub struct Hw {
    pub r: Registros,
    pub version: &'static Version,
    /// Función PCI, para las escrituras por CSI.
    funcion: u32,
    /// Página del PHY o del MCU que está elegida.
    pagina: Cell<u16>,
    /// Esperas vencidas y la última.
    vencidas: Cell<u32>,
    ultima: Cell<&'static str>,
}

impl Hw {
    pub fn nuevo(r: Registros, version: &'static Version, funcion: u8) -> Hw {
        Hw {
            r,
            version,
            funcion: u32::from(funcion),
            pagina: Cell::new(OCP_PHY_BASE),
            vencidas: Cell::new(0),
            ultima: Cell::new(""),
        }
    }

    /// Esperas vencidas desde el arranque y cuál fue la última.
    pub fn vencidas(&self) -> (u32, &'static str) {
        (self.vencidas.get(), self.ultima.get())
    }

    /// Espera hasta `us` microsegundos; si vence queda contada con `que`.
    pub fn esperar(&self, que: &'static str, us: u64, listo: impl FnMut() -> bool) -> bool {
        let bien = espera::hasta(us, listo);
        if !bien {
            self.vencidas.set(self.vencidas.get().saturating_add(1));
            self.ultima.set(que);
        }
        bien
    }

    /// `true` si el chip ya no está en el bus.
    pub fn ausente(&self) -> bool {
        self.r.leer32(TX_CONFIG) == u32::MAX
    }

    pub fn es_125(&self) -> bool {
        self.version.generacion == Gen::Multigiga
    }

    pub fn bits8(&self, reg: usize, quitar: u8, poner: u8) {
        self.r.cambiar8(reg, quitar, poner);
    }

    /// Cambia un registro `ConfigN` solo si hace falta (van bajo `Cfg9346`).
    pub fn config_si(&self, reg: usize, bit: u8, poner: bool) {
        let v = self.r.leer8(reg);
        let nuevo = if poner { v | bit } else { v & !bit };
        if nuevo != v {
            self.r.escribir8(reg, nuevo);
        }
    }

    pub fn abrir_config(&self) {
        self.r.escribir8(CFG9346, CFG_ABRIR);
    }

    pub fn cerrar_config(&self) {
        self.r.escribir8(CFG9346, CFG_CERRAR);
    }

    // --- ERI ------------------------------------------------------------------

    fn eri_orden(&self, tipo: u32) -> u32 {
        // En el 8168fp la gestión cuelga de otra base.
        if tipo == ERI_OOB && self.version.base_gestion_alta { 0xf70 << 18 } else { 0 }
    }

    fn eri_escribir_tipo(&self, dir: u16, mascara: u32, valor: u32, tipo: u32) {
        let cmd = BANDERA | tipo | (mascara & 0xf) << 12 | u32::from(dir & !3) | self.eri_orden(tipo);
        self.r.escribir32(ERIDR, valor);
        self.r.escribir32(ERIAR, cmd);
        self.esperar("escritura ERI", 10_000, || self.r.leer32(ERIAR) & BANDERA == 0);
    }

    fn eri_leer_tipo(&self, dir: u16, tipo: u32) -> u32 {
        let cmd = tipo | 0xf << 12 | u32::from(dir & !3) | self.eri_orden(tipo);
        self.r.escribir32(ERIAR, cmd);
        if self.esperar("lectura ERI", 10_000, || self.r.leer32(ERIAR) & BANDERA != 0) { self.r.leer32(ERIDR) } else { u32::MAX }
    }

    /// `mascara`: los bytes que se escriben, un bit por cada uno.
    pub fn eri_escribir(&self, dir: u16, mascara: u32, valor: u32) {
        self.eri_escribir_tipo(dir, mascara, valor, ERI_EXGMAC);
    }

    pub fn eri_leer(&self, dir: u16) -> u32 {
        self.eri_leer_tipo(dir, ERI_EXGMAC)
    }

    pub fn eri_cambiar(&self, dir: u16, quitar: u32, poner: u32) {
        let v = self.eri_leer(dir);
        self.eri_escribir(dir, 0xf, (v & !quitar) | poner);
    }

    // --- OCP del MAC y del PHY ------------------------------------------------

    pub fn mac_escribir(&self, reg: u16, valor: u16) {
        self.r.escribir32(OCPDR, BANDERA | u32::from(reg & !1) << 15 | u32::from(valor));
    }

    pub fn mac_leer(&self, reg: u16) -> u16 {
        self.r.escribir32(OCPDR, u32::from(reg & !1) << 15);
        self.r.leer32(OCPDR) as u16
    }

    pub fn mac_cambiar(&self, reg: u16, quitar: u16, poner: u16) {
        let v = self.mac_leer(reg);
        self.mac_escribir(reg, (v & !quitar) | poner);
    }

    pub fn ocp_phy_escribir(&self, reg: u16, valor: u16) {
        self.r.escribir32(GPHY_OCP, BANDERA | u32::from(reg & !1) << 15 | u32::from(valor));
        self.esperar("escritura OCP del PHY", 1_000, || self.r.leer32(GPHY_OCP) & BANDERA == 0);
    }

    pub fn ocp_phy_leer(&self, reg: u16) -> u16 {
        self.r.escribir32(GPHY_OCP, u32::from(reg & !1) << 15);
        if self.esperar("lectura OCP del PHY", 1_000, || self.r.leer32(GPHY_OCP) & BANDERA != 0) {
            self.r.leer32(GPHY_OCP) as u16
        } else {
            u16::MAX
        }
    }

    // --- PHY por registros MII ------------------------------------------------

    fn phyar_escribir(&self, reg: u16, valor: u16) {
        self.r.escribir32(PHYAR, BANDERA | u32::from(reg & 0x1f) << 16 | u32::from(valor));
        self.esperar("escritura PHYAR", 2_000, || self.r.leer32(PHYAR) & BANDERA == 0);
        espera::pausa_us(20);
    }

    fn phyar_leer(&self, reg: u16) -> u16 {
        self.r.escribir32(PHYAR, u32::from(reg & 0x1f) << 16);
        let v = if self.esperar("lectura PHYAR", 2_000, || self.r.leer32(PHYAR) & BANDERA != 0) {
            self.r.leer32(PHYAR) as u16
        } else {
            u16::MAX
        };
        espera::pausa_us(20);
        v
    }

    /// El 8168dp abre el camino al PHY con un bit aparte.
    fn dp_abrir(&self, abrir: bool) {
        let v = self.r.leer32(0xd0);
        self.r.escribir32(0xd0, if abrir { v & !0x0002_0000 } else { v | 0x0002_0000 });
    }

    /// Escribe el registro MII `reg` de la página elegida (el 0x1f la elige).
    pub fn phy_escribir(&self, reg: u16, valor: u16) {
        match self.version.mdio {
            Mdio::Phyar => self.phyar_escribir(reg, valor),
            Mdio::Dp => {
                self.dp_abrir(true);
                self.phyar_escribir(reg, valor);
                self.dp_abrir(false);
            }
            Mdio::Ocp => {
                if reg == 0x1f {
                    self.pagina.set(if valor == 0 { OCP_PHY_BASE } else { valor << 4 });
                    return;
                }
                let base = self.pagina.get();
                // En una página distinta de la estándar los registros van desde el 0x10.
                let reg = if base != OCP_PHY_BASE { reg.wrapping_sub(0x10) } else { reg };
                if self.version.sin_irq_al_apagar_phy && base == OCP_PHY_BASE && reg == 0 {
                    // Defecto del 8168g: sin interrupciones del MCU del PHY antes de apagarlo.
                    if valor & 0x8000 != 0 || valor & 0x0800 == 0 {
                        self.eri_cambiar(0x1a8, 0, 0xfc00_0000);
                    } else {
                        self.eri_cambiar(0x1a8, 0xfc00_0000, 0);
                    }
                }
                self.ocp_phy_escribir(base.wrapping_add(reg.wrapping_mul(2)), valor);
            }
        }
    }

    pub fn phy_leer(&self, reg: u16) -> u16 {
        match self.version.mdio {
            Mdio::Phyar => self.phyar_leer(reg),
            Mdio::Dp => {
                // Este chip contesta mal su segundo identificador.
                if reg == 3 {
                    return 0xc912;
                }
                self.dp_abrir(true);
                let v = self.phyar_leer(reg);
                self.dp_abrir(false);
                v
            }
            Mdio::Ocp => {
                let base = self.pagina.get();
                if reg == 0x1f {
                    return if base == OCP_PHY_BASE { 0 } else { base >> 4 };
                }
                let reg = if base != OCP_PHY_BASE { reg.wrapping_sub(0x10) } else { reg };
                self.ocp_phy_leer(base.wrapping_add(reg.wrapping_mul(2)))
            }
        }
    }

    /// Las escrituras de un firmware al MCU del MAC.
    pub fn mcu_escribir(&self, reg: u16, valor: u16) {
        if reg == 0x1f {
            self.pagina.set(valor << 4);
        } else {
            self.mac_escribir(self.pagina.get().wrapping_add(reg), valor);
        }
    }

    pub fn mcu_leer(&self, reg: u16) -> u16 {
        self.mac_leer(self.pagina.get().wrapping_add(reg))
    }

    /// Vuelve a la página estándar (un firmware puede dejar otra).
    pub fn pagina_estandar(&self) {
        self.pagina.set(OCP_PHY_BASE);
    }

    // --- EPHY, efuse y CSI ----------------------------------------------------

    fn ephy_mascara(&self) -> u16 {
        if self.es_125() { 0x7f } else { 0x1f }
    }

    pub fn ephy_escribir(&self, reg: u16, valor: u16) {
        self.r.escribir32(EPHYAR, BANDERA | u32::from(reg & self.ephy_mascara()) << 16 | u32::from(valor));
        self.esperar("escritura EPHY", 1_000, || self.r.leer32(EPHYAR) & BANDERA == 0);
        espera::pausa_us(10);
    }

    pub fn ephy_leer(&self, reg: u16) -> u16 {
        self.r.escribir32(EPHYAR, u32::from(reg & self.ephy_mascara()) << 16);
        if self.esperar("lectura EPHY", 1_000, || self.r.leer32(EPHYAR) & BANDERA != 0) { self.r.leer32(EPHYAR) as u16 } else { u16::MAX }
    }

    /// Ajustes del PHY del enlace PCIe: (registro, bits que se quitan, que se ponen).
    pub fn ephy_ajustar(&self, tabla: &[(u16, u16, u16)]) {
        for &(reg, quitar, poner) in tabla {
            let v = self.ephy_leer(reg);
            self.ephy_escribir(reg, (v & !quitar) | poner);
        }
    }

    pub fn efuse_leer(&self, reg: u16) -> u8 {
        self.r.escribir32(EFUSEAR, u32::from(reg & 0x3ff) << 8);
        if self.esperar("lectura efuse", 30_000, || self.r.leer32(EFUSEAR) & BANDERA != 0) { self.r.leer32(EFUSEAR) as u8 } else { 0xff }
    }

    fn csi_cambiar(&self, dir: u32, quitar: u32, poner: u32) {
        let base = (dir & 0xffc) | 0x0000_f000 | self.funcion << 16;
        self.r.escribir32(CSIAR, base);
        if !self.esperar("lectura CSI", 1_000, || self.r.leer32(CSIAR) & BANDERA != 0) {
            return;
        }
        let v = (self.r.leer32(CSIDR) & !quitar) | poner;
        self.r.escribir32(CSIDR, v);
        self.r.escribir32(CSIAR, BANDERA | base);
        self.esperar("escritura CSI", 1_000, || self.r.leer32(CSIAR) & BANDERA == 0);
    }

    /// Latencias de entrada a L0s y L1 que declara el chip (configuración
    /// 0x70f): por configuración y, si no se deja, por CSI.
    pub fn latencia_aspm(&self, aparato: &Aparato, valor: u8) {
        if aparato.config_escribir(0x70f, 1, u64::from(valor)).is_err() {
            self.csi_cambiar(0x70c, 0xff00_0000, u32::from(valor) << 24);
        }
    }

    /// Sin el plazo de receptor en Gen3 que no cumple el 8126.
    pub fn sin_plazo_zrxdc(&self, aparato: &Aparato) {
        let Ok(v) = aparato.config_leer(0x890, 1) else {
            self.csi_cambiar(0x890, 1, 0);
            return;
        };
        if aparato.config_escribir(0x890, 1, v & !1).is_err() {
            self.csi_cambiar(0x890, 1, 0);
        }
    }

    /// Permite o no que el chip pida apagar el reloj PCIe (Link Control).
    pub fn pedir_reloj(&self, aparato: &Aparato, permitir: bool) {
        let caps = Capacidades::de(aparato);
        if let Ok(Some(c)) = caps.buscar(id::PCIE)
            && let Ok(v) = caps.leer16(c + 0x10)
        {
            let nuevo = if permitir { v | 0x100 } else { v & !0x100 };
            let _ = caps.escribir16(c + 0x10, nuevo);
        }
    }

    // --- Canal con la gestión de la placa (DASH) ------------------------------

    pub fn gestion_leer(&self, reg: u16) -> u32 {
        self.eri_leer_tipo(reg, ERI_OOB)
    }

    pub fn gestion_escribir(&self, mascara: u32, reg: u16, valor: u32) {
        self.eri_escribir_tipo(reg, mascara, valor, ERI_OOB);
    }

    /// OCP del 8168dp, por `OCPAR`/`OCPDR`.
    pub fn dp_ocp_leer(&self, reg: u16) -> u32 {
        self.r.escribir32(OCPAR, 0xf << 12 | u32::from(reg & 0xfff));
        if self.esperar("lectura OCP de gestión", 2_000, || self.r.leer32(OCPAR) & BANDERA != 0) { self.r.leer32(OCPDR) } else { u32::MAX }
    }

    pub fn dp_ocp_escribir(&self, mascara: u32, reg: u16, valor: u32) {
        self.r.escribir32(OCPDR, valor);
        self.r.escribir32(OCPAR, BANDERA | (mascara & 0xf) << 12 | u32::from(reg & 0xfff));
        self.esperar("escritura OCP de gestión", 2_000, || self.r.leer32(OCPAR) & BANDERA == 0);
    }

    pub fn reiniciar(&self) -> bool {
        self.r.escribir8(CHIP_CMD, CMD_REINICIO);
        self.esperar("reinicio del chip", 100_000, || self.r.leer8(CHIP_CMD) & CMD_REINICIO == 0)
    }
}
