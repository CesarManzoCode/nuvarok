//! Los modelos y lo que cambia entre ellos: valores de fábrica, ajustes que
//! dejó el fabricante del equipo, arranque, alimentación y voltajes.

use controlador::espera;

use crate::chip::Puente;
use crate::registros::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modelo {
    R5209,
    R5229,
    /// RTL8402.
    R5286,
    /// RTL8411B.
    R5287,
    /// RTL8411.
    R5289,
    R5227,
    R522a,
    R5249,
    R524a,
    R525a,
    R5260,
    R5261,
    R5228,
    R5264,
}

impl Modelo {
    pub fn de(aparato: u16) -> Option<Modelo> {
        Some(match aparato {
            0x5209 => Modelo::R5209,
            0x5229 => Modelo::R5229,
            0x5286 => Modelo::R5286,
            0x5287 => Modelo::R5287,
            0x5289 => Modelo::R5289,
            0x5227 => Modelo::R5227,
            0x522A => Modelo::R522a,
            0x5249 => Modelo::R5249,
            0x524A => Modelo::R524a,
            0x525A => Modelo::R525a,
            0x5260 => Modelo::R5260,
            0x5261 => Modelo::R5261,
            0x5228 => Modelo::R5228,
            0x5264 => Modelo::R5264,
            _ => return None,
        })
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Modelo::R5209 => "RTS5209",
            Modelo::R5229 => "RTS5229",
            Modelo::R5286 => "RTL8402",
            Modelo::R5287 => "RTL8411B",
            Modelo::R5289 => "RTL8411",
            Modelo::R5227 => "RTS5227",
            Modelo::R522a => "RTS522A",
            Modelo::R5249 => "RTS5249",
            Modelo::R524a => "RTS524A",
            Modelo::R525a => "RTS525A",
            Modelo::R5260 => "RTS5260",
            Modelo::R5261 => "RTS5261",
            Modelo::R5228 => "RTS5228",
            Modelo::R5264 => "RTS5264",
        }
    }

    /// El BAR con los registros.
    pub fn bar(self) -> u32 {
        if matches!(self, Modelo::R525a | Modelo::R5264) { 1 } else { 0 }
    }

    /// Los de la familia del RTL8411.
    pub fn es_8411(self) -> bool {
        matches!(self, Modelo::R5286 | Modelo::R5287 | Modelo::R5289)
    }

    /// Los que programan el PLL de otra forma.
    pub fn pll_nuevo(self) -> bool {
        matches!(self, Modelo::R5261 | Modelo::R5228 | Modelo::R5264)
    }
}

/// Lo que se sabe de este lector en este equipo.
#[derive(Clone, Copy, Debug)]
pub struct Ajustes {
    pub sdr50: bool,
    pub sdr104: bool,
    pub ocho: bool,
    pub sin_mmc: bool,
    pub express: bool,
    /// La alimentación de la Memory Stick va aparte.
    pub ms_aparte: bool,
    /// Ranura montada al revés.
    pub ranura_invertida: bool,
    pub cd_invertida: bool,
    pub seguro_invertido: bool,
    pub rtd3: bool,
    pub card_drive: u8,
    pub fuerza_18: u8,
    pub fuerza_33: u8,
    /// Fase de envío para SDR104 y SDR50.
    pub fase_sdr104: u8,
    pub fase_sdr50: u8,
    pub ocp: bool,
    pub ocp_umbral: u8,
    pub ocp_filtro: u8,
    pub ltr: bool,
    /// Compuertas de L1 en reposo y en siesta, si el modelo las maneja.
    pub compuertas: Option<(u8, u8)>,
    /// La compuerta MBIAS2 depende de que haya tarjeta.
    pub mbias_segun_tarjeta: bool,
    /// El registro de control de energía 3, que se mudó entre modelos.
    pub pm_ctrl3: u16,
    /// RTL8411B en encapsulado de 48 patas.
    pub qfn48: bool,
}

impl Ajustes {
    pub fn de(m: Modelo) -> Ajustes {
        let mut a = Ajustes {
            sdr50: true,
            sdr104: true,
            ocho: false,
            sin_mmc: false,
            express: false,
            ms_aparte: false,
            ranura_invertida: false,
            cd_invertida: false,
            seguro_invertido: false,
            rtd3: false,
            card_drive: RTSX_CARD_DRIVE_DEFAULT,
            fuerza_18: CFG_DRIVER_TYPE_B,
            fuerza_33: CFG_DRIVER_TYPE_B,
            fase_sdr104: 27,
            fase_sdr50: 27,
            ocp: false,
            ocp_umbral: 0,
            ocp_filtro: 0,
            ltr: false,
            compuertas: None,
            mbias_segun_tarjeta: false,
            pm_ctrl3: PM_CTRL3,
            qfn48: false,
        };
        let compuertas_5250 = Some((LTR_L1OFF_SSPWRGATE_5250_DEF, LTR_L1OFF_SNOOZE_SSPWRGATE_5250_DEF));
        match m {
            Modelo::R5209 => {
                a.ocho = true;
                a.card_drive = RTS5209_CARD_DRIVE_DEFAULT;
                (a.fuerza_18, a.fuerza_33) = (DRIVER_TYPE_B, DRIVER_TYPE_D);
            }
            Modelo::R5229 => (a.fuerza_18, a.fuerza_33) = (DRIVER_TYPE_B, DRIVER_TYPE_D),
            Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => {
                a.card_drive = RTL8411_CARD_DRIVE_DEFAULT;
                (a.fuerza_18, a.fuerza_33) = (DRIVER_TYPE_B, DRIVER_TYPE_D);
                (a.fase_sdr104, a.fase_sdr50) = (23, 7);
            }
            Modelo::R5227 => a.ltr = true,
            Modelo::R522a => {
                (a.fase_sdr104, a.fase_sdr50) = (20, 20);
                a.pm_ctrl3 = RTS522A_PM_CTRL3;
                a.ltr = true;
                a.compuertas = Some((0x7F, 0x78));
                (a.ocp, a.ocp_umbral, a.ocp_filtro) = (true, RTS522A_OCP_THD_800, SD_OCP_GLITCH_10M);
            }
            Modelo::R5249 => {
                (a.fase_sdr104, a.fase_sdr50) = (1, 29);
                a.ltr = true;
            }
            Modelo::R524a => {
                (a.fase_sdr104, a.fase_sdr50) = (27, 29);
                a.pm_ctrl3 = RTS524A_PM_CTRL3;
                a.ltr = true;
                a.compuertas = compuertas_5250;
                a.mbias_segun_tarjeta = true;
                (a.ocp, a.ocp_umbral, a.ocp_filtro) = (true, RTS524A_OCP_THD_800, SD_OCP_GLITCH_10M);
            }
            Modelo::R525a => {
                (a.fase_sdr104, a.fase_sdr50) = (25, 29);
                a.pm_ctrl3 = RTS524A_PM_CTRL3;
                a.ltr = true;
                a.compuertas = compuertas_5250;
                a.mbias_segun_tarjeta = true;
                (a.ocp, a.ocp_umbral, a.ocp_filtro) = (true, RTS525A_OCP_THD_800, SD_OCP_GLITCH_10M);
            }
            Modelo::R5260 => {
                (a.fase_sdr104, a.fase_sdr50) = (27, 29);
                a.pm_ctrl3 = RTS524A_PM_CTRL3;
                a.ltr = true;
                a.compuertas = compuertas_5250;
                a.mbias_segun_tarjeta = true;
                (a.ocp, a.ocp_umbral, a.ocp_filtro) =
                    (true, RTS5260_DVCC_OCP_THD_970, SD_OCP_GLITCH_100U | SDVIO_OCP_GLITCH_800U);
            }
            Modelo::R5261 => {
                a.pm_ctrl3 = RTS5261_AUTOLOAD_CFG3;
                (a.fuerza_18, a.fuerza_33) = (0, 0);
                a.ltr = true;
                a.compuertas = Some((0x7F, 0x78));
                (a.ocp, a.ocp_umbral, a.ocp_filtro) = (true, RTS5261_LDO1_OCP_THD_1040, SD_OCP_GLITCH_800U);
            }
            Modelo::R5228 => {
                (a.fase_sdr104, a.fase_sdr50) = (28, 27);
                a.pm_ctrl3 = RTS5228_AUTOLOAD_CFG3;
                a.ltr = true;
                a.compuertas = Some((0x7F, 0x78));
                (a.ocp, a.ocp_umbral, a.ocp_filtro) = (true, RTS5228_LDO1_OCP_THD_930, SD_OCP_GLITCH_800U);
            }
            Modelo::R5264 => {
                (a.fase_sdr104, a.fase_sdr50) = (24, 24);
                a.sin_mmc = true;
                a.pm_ctrl3 = RTS5264_AUTOLOAD_CFG3;
                (a.fuerza_18, a.fuerza_33) = (0, 0);
                a.ltr = true;
                a.compuertas = Some((0x7F, 0x78));
                a.mbias_segun_tarjeta = true;
                (a.ocp, a.ocp_umbral, a.ocp_filtro) =
                    (true, RTS5264_LDO1_OCP_THD_1150, SD_OCP_GLITCH_800U | SDVIO_OCP_GLITCH_800U);
            }
        }
        a
    }
}

/// Fuerza de las patas según el índice que dejó el fabricante (CLK, CMD, DAT).
const FUERZA_5227: ([[u8; 3]; 4], [[u8; 3]; 4]) = (
    [[0x13; 3], [0x96; 3], [0x7F; 3], [0x96; 3]],
    [[0x99; 3], [0xAA; 3], [0xFE; 3], [0xB3; 3]],
);
const FUERZA_5249: ([[u8; 3]; 4], [[u8; 3]; 4]) = (
    [[0x11, 0x11, 0x18], [0x55, 0x55, 0x5C], [0xFF; 3], [0x96; 3]],
    [[0xC4; 3], [0x3C; 3], [0xFE; 3], [0xB3; 3]],
);
const FUERZA_5260: ([[u8; 3]; 4], [[u8; 3]; 4]) = (
    [[0x11; 3], [0x22; 3], [0x55; 3], [0x33; 3]],
    [[0x35, 0x33, 0x33], [0x8A, 0x88, 0x88], [0xBD, 0xBB, 0xBB], [0x9B, 0x99, 0x99]],
);
const FUERZA_5261: ([[u8; 3]; 4], [[u8; 3]; 4]) = (
    [[0x96; 3], [0x96; 3], [0x7F; 3], [0x13; 3]],
    [[0xB3; 3], [0x3A; 3], [0xE6; 3], [0x99; 3]],
);
const FUERZA_5228: ([[u8; 3]; 4], [[u8; 3]; 4]) = (
    [[0x13; 3], [0x96; 3], [0x7F; 3], [0x96; 3]],
    [[0x99; 3], [0xB5; 3], [0xE6, 0x7E, 0xFE], [0x6B; 3]],
);
const FUERZA_5264: ([[u8; 3]; 4], [[u8; 3]; 4]) = (
    [[0x88; 3], [0x77; 3], [0x99; 3], [0x66; 3]],
    [[0x99; 3], [0x77; 3], [0xBB; 3], [0x65; 3]],
);

/// El orden en que los primeros modelos numeran los tipos de fuerza.
const TIPOS_DE_FUERZA: [u8; 4] = [0x01, 0x02, 0x05, 0x03];

/// Resistencias de las patas de la ranura SD: (registro, valor).
type Patas = &'static [(u16, u8)];

impl Puente {
    fn patas(&self, encendida: bool) -> Patas {
        const C1: u16 = CARD_PULL_CTL1;
        const C2: u16 = CARD_PULL_CTL2;
        const C3: u16 = CARD_PULL_CTL3;
        const C4: u16 = CARD_PULL_CTL4;
        const C5: u16 = CARD_PULL_CTL5;
        const C6: u16 = CARD_PULL_CTL6;
        match (self.modelo, encendida) {
            (Modelo::R5209, true) => &[(C1, 0xAA), (C2, 0xAA), (C3, 0xE9)],
            (Modelo::R5209, false) => &[(C1, 0x55), (C2, 0x55), (C3, 0xD5)],
            (Modelo::R5229, true) if self.version == 2 => &[(C2, 0xAA), (C3, 0xD9)],
            (Modelo::R5229, false) if self.version == 2 => &[(C2, 0x55), (C3, 0xE5)],
            (Modelo::R5229 | Modelo::R5227 | Modelo::R522a, true) => &[(C2, 0xAA), (C3, 0xE9)],
            (Modelo::R5229 | Modelo::R5227 | Modelo::R522a, false) => &[(C2, 0x55), (C3, 0xD5)],
            (Modelo::R5261 | Modelo::R5228 | Modelo::R5264, true) => &[(C2, 0xAA), (C3, 0xE9)],
            (Modelo::R5261 | Modelo::R5228 | Modelo::R5264, false) => &[(C2, 0x55), (C3, 0xD5)],
            (Modelo::R5249 | Modelo::R524a | Modelo::R525a | Modelo::R5260, true) => &[(C1, 0x66), (C2, 0xAA), (C3, 0xE9), (C4, 0xAA)],
            (Modelo::R5249 | Modelo::R524a | Modelo::R525a | Modelo::R5260, false) => &[(C1, 0x66), (C2, 0x55), (C3, 0xD5), (C4, 0x55)],
            (Modelo::R5287, true) if self.ajustes.qfn48 => &[(C2, 0xAA), (C3, 0xF9), (C6, 0x19)],
            (Modelo::R5287, false) if self.ajustes.qfn48 => &[(C2, 0x55), (C3, 0xF5), (C6, 0x15)],
            (Modelo::R5287, true) => &[(C1, 0xAA), (C2, 0xAA), (C3, 0xD9), (C4, 0x59), (C5, 0x55), (C6, 0x15)],
            (Modelo::R5287, false) => &[(C1, 0x65), (C2, 0x55), (C3, 0xD5), (C4, 0x59), (C5, 0x55), (C6, 0x15)],
            (Modelo::R5286 | Modelo::R5289, true) => &[(C1, 0xAA), (C2, 0xAA), (C3, 0xA9), (C4, 0x09), (C5, 0x09), (C6, 0x04)],
            (Modelo::R5286 | Modelo::R5289, false) => &[(C1, 0x65), (C2, 0x55), (C3, 0x95), (C4, 0x09), (C5, 0x05), (C6, 0x04)],
        }
    }

    pub fn poner_patas(&mut self, encendida: bool) {
        for &(r, v) in self.patas(encendida) {
            self.poner(r, 0xFF, v);
        }
    }

    pub fn leer_version(&mut self) {
        self.version = match self.modelo {
            Modelo::R5209 => self.r.leer8(RTSX_DUM_REG) & 0x0F,
            m if m.es_8411() => self.leer(SYS_VER) & 0x0F,
            _ => self.leer(DUMMY_REG_RESET_0) & IC_VERSION_MASK,
        };
        if self.modelo == Modelo::R5287 {
            self.ajustes.qfn48 = self.leer(RTL8411B_PACKAGE_MODE) & 0x2 != 0;
        }
        if self.modelo == Modelo::R5261 && self.leer(RTS5261_FW_STATUS) & RTS5261_EXPRESS_LINK_FAIL_MASK == 0 {
            self.ajustes.express = true;
        }
        if self.modelo == Modelo::R5264 && self.leer(RTS5264_FW_STATUS) & RTS5264_EXPRESS_LINK_FAIL_MASK == 0 {
            self.ajustes.express = true;
        }
    }

    /// Los ajustes que el fabricante dejó en la configuración PCI. Los de los
    /// RTS5261 y RTS5264 salen de sus fusibles al arrancar.
    pub fn leer_ajustes_del_equipo(&mut self) {
        let reg1 = self.config32(PCR_SETTING_REG1);
        let valido = reg1 != u32::MAX && reg1 & 0x100_0000 == 0;
        let fuerza_18 = ((reg1 >> 26) & 3) as u8;
        let patas = (((reg1 >> 25) & 1) << 6) as u8;
        match self.modelo {
            Modelo::R5209 => {
                if reg1 != u32::MAX && reg1 & 0x80 == 0 {
                    self.ajustes.ms_aparte = reg1 & 0x08 == 0;
                }
                let reg2 = self.config32(PCR_SETTING_REG2);
                if reg2 != u32::MAX && reg2 & 0x80 != 0 {
                    self.ajustes.fuerza_18 = ((reg2 >> 3) & 7) as u8;
                    self.ajustes.fuerza_33 = (reg2 & 7) as u8;
                    self.ajustes.card_drive = (reg2 >> 8) as u8;
                }
            }
            Modelo::R5229 => {
                if !valido {
                    return;
                }
                self.ajustes.fuerza_18 = TIPOS_DE_FUERZA[usize::from(fuerza_18)];
                self.ajustes.card_drive = (self.ajustes.card_drive & 0x3F) | patas;
                let reg2 = self.config32(PCR_SETTING_REG2);
                self.ajustes.fuerza_33 = TIPOS_DE_FUERZA[((reg2 >> 5) & 3) as usize];
            }
            Modelo::R5286 | Modelo::R5289 => {
                if !valido {
                    return;
                }
                self.ajustes.fuerza_18 = TIPOS_DE_FUERZA[usize::from(fuerza_18)];
                self.ajustes.card_drive = (self.ajustes.card_drive & 0x3F) | patas;
                self.ajustes.fuerza_33 = (self.config8(PCR_SETTING_REG3) >> 5) & 7;
            }
            Modelo::R5287 => {
                if valido {
                    self.ajustes.fuerza_18 = TIPOS_DE_FUERZA[usize::from(fuerza_18)];
                    self.ajustes.fuerza_33 = TIPOS_DE_FUERZA[(reg1 & 3) as usize];
                }
            }
            Modelo::R5261 | Modelo::R5264 => {}
            m => {
                if matches!(m, Modelo::R5249 | Modelo::R524a | Modelo::R525a) {
                    self.config_poner32(0x718, 0x0007_C000);
                }
                if !valido {
                    return;
                }
                self.ajustes.fuerza_18 = fuerza_18;
                if m != Modelo::R5228 {
                    self.ajustes.card_drive = (self.ajustes.card_drive & 0x3F) | patas;
                }
                let reg2 = self.config32(PCR_SETTING_REG2);
                if reg2 == u32::MAX {
                    return;
                }
                self.ajustes.rtd3 = match m {
                    Modelo::R522a | Modelo::R5228 => reg2 & 0x02 != 0,
                    Modelo::R524a | Modelo::R525a => reg2 & 0x04 != 0,
                    _ => false,
                };
                if reg2 & 0x10 != 0 {
                    self.ajustes.sin_mmc = true;
                }
                self.ajustes.fuerza_33 = ((reg2 >> 5) & 3) as u8;
                self.ajustes.ranura_invertida = reg2 & 0x4000 != 0;
                if m != Modelo::R5260 {
                    self.ajustes.cd_invertida = reg2 & 0x80_0000 != 0;
                    self.ajustes.seguro_invertido = reg2 & 0x40_0000 != 0;
                }
            }
        }
    }

    // ---- arranque del puente ------------------------------------------------

    /// Deja el puente listo: relojes, PHY, patas y lo propio de cada modelo.
    pub fn arrancar(&mut self) {
        let m = self.modelo;
        if m == Modelo::R5228 {
            self.poner(RTS5228_LDO1_CFG1, RTS5228_LDO1_SR_TIME_MASK, RTS5228_LDO1_SR_0_5);
        }
        self.r.escribir32(RTSX_HCBAR, self.bufer.bus() as u32);
        self.habilitar_avisos();
        if matches!(m, Modelo::R5261 | Modelo::R5264) {
            self.poner(RTS5261_FW_CFG1, RTS5261_MCU_CLOCK_GATING, 0);
            self.poner(RTS5261_REG_FPDCTL, SSC_POWER_DOWN, 0);
        } else {
            self.poner(FPDCTL, SSC_POWER_DOWN, 0);
        }
        espera::pausa_us(200);
        self.aspm(false);
        self.optimizar_phy();

        self.poner(CLK_DIV, 0x07, 0x07);
        self.poner(HOST_SLEEP_STATE, 0x03, 0x00);
        self.poner(CARD_CLK_EN, 0x1E, 0);
        self.poner(CHANGE_LINK_STATE, 0x0A, 0);
        self.poner(CARD_DRIVE_SEL, 0xFF, self.ajustes.card_drive);
        self.poner(SSC_CTL1, 0xFF, SSC_8X_EN | SSC_SEL_4M);
        match m {
            Modelo::R5261 | Modelo::R5228 => self.poner(SSC_CTL2, 0xFF, RTS5261_SSC_DEPTH_2M),
            Modelo::R5264 if self.version == 0 => self.poner(SSC_CTL1, SSC_RSTB, 0),
            Modelo::R5264 => self.poner(SSC_CTL2, 0xFF, RTS5261_SSC_DEPTH_2M),
            _ => self.poner(SSC_CTL2, 0xFF, 0x12),
        }
        self.poner(CHANGE_LINK_STATE, 0x16, 0x10);
        self.poner(IRQSTAT0, LINK_RDY_INT, LINK_RDY_INT);
        self.poner(PERST_GLITCH_WIDTH, 0xFF, 0x80);
        self.poner(RCCTL, 0x01, 0x00);
        self.poner(NFTS_TX_CTRL, 0x02, 0);
        if matches!(m, Modelo::R524a | Modelo::R525a | Modelo::R5260 | Modelo::R5261 | Modelo::R5228 | Modelo::R5264) {
            self.poner(PM_CLK_FORCE_CTL, 1, 1);
        }
        self.preparar_ocp();
        self.pedir_clkreq();
        self.config_poner8(0x70F, 0x5B);
        self.propio();
        // Con el ASPM por registro, queda forzado mientras haya trabajo.
        if matches!(m, Modelo::R522a | Modelo::R524a | Modelo::R525a | Modelo::R5260 | Modelo::R5261 | Modelo::R5228 | Modelo::R5264) {
            self.poner(ASPM_FORCE_CTL, 0x30, 0x30);
        }
    }

    fn optimizar_phy(&mut self) {
        use crate::registros::phy::*;
        match self.modelo {
            Modelo::R5209 => self.phy_poner(PHY_PCR, 0xB966),
            Modelo::R5229 => self.phy_poner(PHY_PCR, 0xBA42),
            Modelo::R5227 => {
                self.poner(PM_CTRL3, D3_DELINK_MODE_EN, 0);
                self.phy_poner(PHY_PCR, 0xBA42);
            }
            Modelo::R522a => {
                self.poner(RTS522A_PM_CTRL3, D3_DELINK_MODE_EN, 0);
                if self.version == 0 {
                    self.phy_poner(PHY_RCR2, PHY_RCR2_INIT_27S);
                    self.phy_poner(PHY_RCR1, PHY_RCR1_INIT_27S);
                    self.phy_poner(PHY_FLD0, PHY_FLD0_INIT_27S);
                    self.phy_poner(PHY_FLD3, PHY_FLD3_INIT_27S);
                    self.phy_poner(PHY_FLD4, PHY_FLD4_INIT_27S);
                }
            }
            Modelo::R5249 => {
                self.poner(PM_CTRL3, D3_DELINK_MODE_EN, 0);
                self.phy_poner(
                    PHY_REV,
                    PHY_REV_RESV
                        | PHY_REV_RXIDLE_LATCHED
                        | PHY_REV_P1_EN
                        | PHY_REV_RXIDLE_EN
                        | PHY_REV_CLKREQ_TX_EN
                        | PHY_REV_RX_PWST
                        | PHY_REV_CLKREQ_DT_1_0
                        | PHY_REV_STOP_CLKRD
                        | PHY_REV_STOP_CLKWR,
                );
                espera::pausa_ms(1);
                self.phy_poner(PHY_BPCR, PHY_BPCR_IBRXSEL | PHY_BPCR_IBTXSEL | PHY_BPCR_IB_FILTER | PHY_BPCR_CMIRROR_EN);
                self.phy_poner(
                    PHY_PCR,
                    PHY_PCR_FORCE_CODE
                        | PHY_PCR_OOBS_CALI_50
                        | PHY_PCR_OOBS_VCM_08
                        | PHY_PCR_OOBS_SEN_90
                        | PHY_PCR_RSSI_EN
                        | PHY_PCR_RX10K,
                );
                self.phy_poner(
                    PHY_RCR2,
                    PHY_RCR2_EMPHASE_EN
                        | PHY_RCR2_NADJR
                        | PHY_RCR2_CDR_SR_2
                        | PHY_RCR2_FREQSEL_12
                        | PHY_RCR2_CDR_SC_12P
                        | PHY_RCR2_CALIB_LATE,
                );
                self.phy_poner(
                    PHY_FLD4,
                    PHY_FLD4_FLDEN_SEL
                        | PHY_FLD4_REQ_REF
                        | PHY_FLD4_RXAMP_OFF
                        | PHY_FLD4_REQ_ADDA
                        | PHY_FLD4_BER_COUNT
                        | PHY_FLD4_BER_TIMER
                        | PHY_FLD4_BER_CHK_EN,
                );
                self.phy_poner(PHY_RDR, PHY_RDR_RXDSEL_1_9 | PHY_SSC_AUTO_PWD);
                self.phy_poner(PHY_RCR1, PHY_RCR1_ADP_TIME_4 | PHY_RCR1_VCO_COARSE);
                self.phy_poner(PHY_FLD3, PHY_FLD3_TIMER_4 | PHY_FLD3_TIMER_6 | PHY_FLD3_RXDELINK);
                self.phy_poner(
                    PHY_TUNE,
                    PHY_TUNE_TUNEREF_1_0
                        | PHY_TUNE_VBGSEL_1252
                        | PHY_TUNE_SDBUS_33
                        | PHY_TUNE_TUNED18
                        | PHY_TUNE_TUNED12
                        | PHY_TUNE_TUNEA12,
                );
            }
            Modelo::R524a => {
                self.poner(RTS524A_PM_CTRL3, D3_DELINK_MODE_EN, 0);
                self.phy_poner(
                    PHY_PCR,
                    PHY_PCR_FORCE_CODE | PHY_PCR_OOBS_CALI_50 | PHY_PCR_OOBS_VCM_08 | PHY_PCR_OOBS_SEN_90 | PHY_PCR_RSSI_EN,
                );
                self.phy_poner(PHY_SSCCR3, PHY_SSCCR3_STEP_IN | PHY_SSCCR3_CHECK_DELAY);
                if self.version == 0 {
                    self.phy_poner(PHY_SSCCR3, PHY_SSCCR3_STEP_IN | PHY_SSCCR3_CHECK_DELAY);
                    self.phy_poner(PHY_SSCCR2, PHY_SSCCR2_PLL_NCODE | PHY_SSCCR2_TIME0 | PHY_SSCCR2_TIME2_WIDTH);
                    self.phy_poner(PHY_ANA1A, PHY_ANA1A_TXR_LOOPBACK | PHY_ANA1A_RXT_BIST | PHY_ANA1A_TXR_BIST | PHY_ANA1A_REV);
                    self.phy_poner(PHY_ANA1D, PHY_ANA1D_DEBUG_ADDR);
                    self.phy_poner(
                        PHY_DIG1E,
                        PHY_DIG1E_REV
                            | PHY_DIG1E_D0_X_D1
                            | PHY_DIG1E_RX_ON_HOST
                            | PHY_DIG1E_RCLK_REF_HOST
                            | PHY_DIG1E_RCLK_TX_EN_KEEP
                            | PHY_DIG1E_RCLK_TX_TERM_KEEP
                            | PHY_DIG1E_RCLK_RX_EIDLE_ON
                            | PHY_DIG1E_TX_TERM_KEEP
                            | PHY_DIG1E_RX_TERM_KEEP
                            | PHY_DIG1E_TX_EN_KEEP
                            | PHY_DIG1E_RX_EN_KEEP,
                    );
                }
                self.phy_poner(
                    PHY_ANA08,
                    PHY_ANA08_RX_EQ_DCGAIN | PHY_ANA08_SEL_RX_EN | PHY_ANA08_RX_EQ_VAL | PHY_ANA08_SCP | PHY_ANA08_SEL_IPI,
                );
            }
            Modelo::R525a => {
                self.poner(RTS524A_PM_CTRL3, D3_DELINK_MODE_EN, 0);
                self.phy_poner(
                    PHY_FLD0_525A,
                    PHY_FLD0_CLK_REQ_20C
                        | PHY_FLD0_RX_IDLE_EN
                        | PHY_FLD0_BIT_ERR_RSTN
                        | PHY_FLD0_BER_COUNT
                        | PHY_FLD0_BER_TIMER
                        | PHY_FLD0_CHECK_EN,
                );
                self.phy_poner(PHY_ANA03, PHY_ANA03_TIMER_MAX | PHY_ANA03_OOBS_DEB_EN | PHY_CMU_DEBUG_EN);
                if self.version == 0 {
                    self.phy_poner(PHY_REV0, PHY_REV0_FILTER_OUT | PHY_REV0_CDR_BYPASS_PFD | PHY_REV0_CDR_RX_IDLE_BYPASS);
                }
            }
            Modelo::R5228 => self.phy_poner(0x07, 0x8F40),
            Modelo::R5264 => {
                if self.subsistema() == (0x1028, 0x0CE1) && self.phy_leer(PHY_REV0) & 0xFE00 > 0x3800 {
                    self.phy_cambiar(PHY_REV0, 0x01FF, 0x3800);
                }
                if self.version == 2 {
                    self.phy_poner(PHY_PCR, 0x5B79);
                }
            }
            Modelo::R5286 | Modelo::R5287 | Modelo::R5289 | Modelo::R5260 | Modelo::R5261 => {}
        }
    }

    /// Lo que cada modelo hace al final de su arranque.
    fn propio(&mut self) {
        match self.modelo {
            Modelo::R5209 => {
                self.poner(CARD_GPIO, 0xFF, 0x03);
                self.poner(ASPM_FORCE_CTL, 0x3F, 0);
                self.poner(PETXCFG, 0x08, 0x08);
                self.poner(CARD_GPIO_DIR, 0xFF, 0x03);
                self.poner(SD30_DRIVE_SEL, 0xFF, self.ajustes.fuerza_33);
            }
            Modelo::R5229 => {
                self.poner(GPIO_CTL, 0x02, 0x02);
                self.poner(ASPM_FORCE_CTL, 0x3F, 0);
                self.poner(PETXCFG, 0x08, 0x08);
                self.poner(LDO_PWR_SEL, 0x03, 0x00);
                self.poner(LDO_PWR_SEL, 0x03, 0x01);
                self.poner(OLT_LED_CTL, 0x0F, 0x02);
                self.poner(SD30_DRIVE_SEL, 0xFF, self.ajustes.fuerza_33);
            }
            Modelo::R5286 | Modelo::R5289 => {
                self.poner(SD30_DRIVE_SEL, 0xFF, self.ajustes.fuerza_33);
                self.poner(CD_PAD_CTL, CD_DISABLE_MASK | CD_AUTO_DISABLE, CD_ENABLE);
            }
            Modelo::R5287 => {
                if self.ajustes.qfn48 {
                    self.poner(CARD_PULL_CTL3, 0xFF, 0xF5);
                }
                self.poner(SD30_DRIVE_SEL, 0xFF, self.ajustes.fuerza_33);
                self.poner(CD_PAD_CTL, CD_DISABLE_MASK | CD_AUTO_DISABLE, CD_ENABLE);
                self.poner(FUNC_FORCE_CTL, 0x06, 0x00);
            }
            Modelo::R5227 => self.propio_5227(),
            Modelo::R522a => {
                self.propio_5227();
                if self.r.leer32(RTSX_BIPR) & SD_EXIST == 0 {
                    self.poner(FPDCTL, OC_POWER_DOWN, OC_POWER_DOWN);
                }
                self.poner(FUNC_FORCE_CTL, FUNC_FORCE_UPME_XMT_DBG, FUNC_FORCE_UPME_XMT_DBG);
                self.poner(PCLK_CTL, 0x04, 0x04);
                self.poner(PM_EVENT_DEBUG, PME_DEBUG_0, PME_DEBUG_0);
                self.poner(PM_CLK_FORCE_CTL, 0xFF, 0x11);
            }
            Modelo::R5249 => self.propio_5249(),
            Modelo::R524a => self.propio_524a(),
            Modelo::R525a => self.propio_525a(),
            Modelo::R5260 => self.propio_5260(),
            Modelo::R5261 => self.propio_5261(),
            Modelo::R5228 => self.propio_5228(),
            Modelo::R5264 => self.propio_5264(),
        }
    }

    /// La latencia que se le anuncia al complejo raíz.
    pub fn latencia_ltr(&mut self, latencia: u32) {
        if !self.enlace.ltr || !self.ajustes.ltr {
            return;
        }
        let b = latencia.to_le_bytes();
        for (r, v) in [MSGTXDATA0, MSGTXDATA1, MSGTXDATA2, MSGTXDATA3].into_iter().zip(b) {
            self.poner(r, 0xFF, v);
        }
        self.poner(LTR_CTL, LTR_TX_EN_MASK | LTR_LATENCY_MODE_MASK, LTR_TX_EN_1 | LTR_LATENCY_MODE_SW);
    }

    /// En reposo el enlace puede dormir; con trabajo se deja despierto.
    pub fn reposo_del_enlace(&mut self, si: bool) {
        use Modelo::{R5228, R522a, R524a, R525a, R5260, R5261, R5264};
        let original = self.enlace.aspm_original;
        let por_registro = matches!(self.modelo, R522a | R524a | R525a | R5260);
        let nuevo_pll = self.modelo.pll_nuevo();
        if si {
            self.latencia_ltr(LTR_L1OFF_LATENCY_DEF);
            self.compuertas_l1(false);
            if por_registro {
                if original & 2 != 0 {
                    self.poner(ASPM_FORCE_CTL, 0x30, 0);
                }
            } else {
                if nuevo_pll {
                    self.poner(ASPM_FORCE_CTL, 0x33, 0x30 | (original as u8 & 2));
                }
                self.aspm(true);
            }
        } else {
            if por_registro {
                self.poner(ASPM_FORCE_CTL, 0x30, 0x30);
            } else {
                self.aspm(false);
                if nuevo_pll {
                    self.poner(ASPM_FORCE_CTL, 0x33, 0x30);
                    self.poner(SD_CFG1, SD_ASYNC_FIFO_NOT_RST, 0);
                }
            }
            if original & 2 != 0 {
                espera::pausa_ms(10);
            }
            self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
            self.compuertas_l1(true);
        }
    }

    /// Entrega la ranura de un RTS5261 o RTS5264 al modo PCIe de la tarjeta
    /// SD Express: a partir de aquí la tarjeta aparece como un NVMe.
    pub fn ceder_a_express(&mut self) {
        let es_5264 = self.modelo == Modelo::R5264;
        if es_5264 {
            self.velocidad_objetivo(false);
            self.config_poner8(0x80E, 0x02);
            self.velocidad_objetivo(true);
        }
        // Plazo de reenlace: 0x8FFF.
        self.poner(AUTOLOAD_CFG_BASE + 1, 0xFF, 0xFF);
        self.poner(AUTOLOAD_CFG_BASE + 2, 0xFF, 0x8F);
        self.poner(AUTOLOAD_CFG_BASE + 3, RELINK_TIME_MASK, 0);
        self.poner(PETXCFG, 0x80, 0x80);
        self.poner(RTS5261_LDO1_CFG0, RTS5261_LDO1_OCP_THD_MASK, self.ajustes.ocp_umbral);
        self.parpadeo(false);
        if es_5264 {
            self.poner(RTS5264_AUTOLOAD_CFG2, RTS5264_CHIP_RST_N_SEL, RTS5264_CHIP_RST_N_SEL);
            self.poner(GPIO_CTL, 0x02, 0x00);
        }
        // Sin avisos de tarjeta, o el enlace no se puede soltar.
        let v = self.r.leer32(RTSX_BIER);
        self.r.escribir32(RTSX_BIER, v & !SD_INT);
        self.poner(RTS5261_AUTOLOAD_CFG4, RTS5261_AUX_CLK_16M_EN, RTS5261_AUX_CLK_16M_EN);
        self.poner(RTS5261_FW_CFG0, RTS5261_FW_ENTER_EXPRESS, RTS5261_FW_ENTER_EXPRESS);
        self.poner(RTS5261_FW_CFG1, RTS5261_MCU_CLOCK_GATING, RTS5261_MCU_CLOCK_GATING);
        self.poner(
            RTS5261_FW_CFG1,
            RTS5261_MCU_BUS_SEL_MASK | RTS5261_MCU_CLOCK_SEL_MASK | RTS5261_DRIVER_ENABLE_FW,
            RTS5261_MCU_CLOCK_SEL_16M | RTS5261_DRIVER_ENABLE_FW,
        );
    }

    /// Las compuertas de L1: con trabajo (`activo`) o en reposo.
    pub fn compuertas_l1(&mut self, activo: bool) {
        let Some((reposo, siesta)) = self.ajustes.compuertas else {
            return;
        };
        let e = self.enlace;
        let mut v = match activo {
            true if e.aspm_l1_1 => siesta,
            false if e.aspm_l1_2 => reposo,
            _ => 0,
        };
        if self.ajustes.mbias_segun_tarjeta && (e.aspm_l1_1 || e.aspm_l1_2) {
            if self.r.leer32(RTSX_BIPR) & SD_EXIST != 0 {
                v &= !L1OFF_MBIAS2_EN_5250;
            } else {
                v |= L1OFF_MBIAS2_EN_5250;
            }
        }
        self.poner(L1SUB_CONFIG3, 0xFF, v);
    }

    fn sondeo_oobs(&mut self, si: bool) {
        if !matches!(self.modelo, Modelo::R525a | Modelo::R5260 | Modelo::R5264) {
            let v = self.phy_leer(0x01);
            self.phy_poner(0x01, if si { v | 1 << 9 } else { v & !(1 << 9) });
        }
        if si {
            self.poner(REG_CFG_OOBS_OFF_TIMER, 0xFF, 0x32);
            self.poner(REG_CFG_OOBS_ON_TIMER, 0xFF, 0x05);
            self.poner(REG_CFG_VCM_ON_TIMER, 0xFF, 0x83);
            self.poner(REG_CFG_OOBS_POLLING, 0xFF, 0xDE);
        } else {
            self.poner(REG_CFG_VCM_ON_TIMER, 0xFF, 0x03);
            self.poner(REG_CFG_OOBS_POLLING, 0xFF, 0x00);
        }
    }

    fn clkreq(&mut self) {
        let v = if self.enlace.algun_subestado() { FORCE_CLKREQ_HIGH } else { FORCE_CLKREQ_LOW };
        self.poner(PETXCFG, FORCE_CLKREQ_DELINK_MASK, v);
    }

    /// Inversión de la detección de tarjeta y del seguro.
    fn polaridad(&mut self) {
        if self.ajustes.ranura_invertida {
            self.poner(PETXCFG, 0x30, 0x30);
        } else {
            self.poner(PETXCFG, 0x20, u8::from(self.ajustes.cd_invertida) << 5);
            self.poner(PETXCFG, 0x10, u8::from(self.ajustes.seguro_invertido) << 4);
        }
    }

    fn propio_5227(&mut self) {
        let es_522a = self.modelo == Modelo::R522a;
        if es_522a {
            let sin_subestados = !self.enlace.algun_subestado();
            self.sondeo_oobs(sin_subestados);
        }
        self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
        self.poner(GPIO_CTL, 0x02, 0x02);
        self.poner(ASPM_FORCE_CTL, 0x3F, 0);
        self.poner(LDO_PWR_SEL, 0x03, 0x00);
        self.poner(LDO_PWR_SEL, 0x03, 0x01);
        self.poner(OLT_LED_CTL, 0x0F, 0x02);
        if self.enlace.ltr {
            self.poner(LTR_CTL, 0xFF, 0xA3);
        }
        self.poner(OBFF_CFG, 0x03, 0x03);
        self.fuerzas(false);
        self.polaridad();
        if es_522a {
            self.poner(RTS522A_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, CD_RESUME_EN_MASK);
            if self.ajustes.rtd3 {
                self.poner(RTS522A_PM_CTRL3, 0x01, 0x01);
                self.poner(RTS522A_PME_FORCE_CTL, 0x30, 0x30);
            } else {
                self.poner(RTS522A_PM_CTRL3, 0x01, 0x00);
                self.poner(RTS522A_PME_FORCE_CTL, 0x30, 0x20);
            }
        } else {
            self.poner(PME_FORCE_CTL, 0xFF, 0x30);
            self.poner(PM_CTRL3, 0x01, 0x00);
        }
        self.clkreq();
        self.poner(self.ajustes.pm_ctrl3, 0x10, 0x00);
    }

    fn propio_5249(&mut self) {
        let serie_52xa = matches!(self.modelo, Modelo::R524a | Modelo::R525a);
        if serie_52xa {
            let sin_subestados = !self.enlace.algun_subestado();
            self.sondeo_oobs(sin_subestados);
        }
        self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
        if serie_52xa {
            self.fusibles_a_autocarga();
        }
        self.poner(L1SUB_CONFIG3, 0xFF, 0x00);
        self.poner(GPIO_CTL, 0x02, 0x02);
        self.poner(ASPM_FORCE_CTL, 0x3F, 0);
        self.poner(LDO_PWR_SEL, 0x03, 0x00);
        self.poner(LDO_PWR_SEL, 0x03, 0x01);
        self.poner(OLT_LED_CTL, 0x0F, 0x02);
        self.fuerzas(false);
        self.polaridad();
        if serie_52xa {
            self.poner(REG_VREF, PWD_SUSPND_EN, PWD_SUSPND_EN);
            self.poner(RTS524A_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, CD_RESUME_EN_MASK);
        }
        match (serie_52xa, self.ajustes.rtd3) {
            (true, true) => {
                self.poner(RTS524A_PM_CTRL3, 0x01, 0x01);
                self.poner(RTS524A_PME_FORCE_CTL, 0x30, 0x30);
            }
            (true, false) => {
                self.poner(RTS524A_PM_CTRL3, 0x01, 0x00);
                self.poner(RTS524A_PME_FORCE_CTL, 0x30, 0x20);
            }
            (false, _) => {
                self.poner(PME_FORCE_CTL, 0xFF, 0x30);
                self.poner(PM_CTRL3, 0x01, 0x00);
            }
        }
        self.clkreq();
        self.poner(self.ajustes.pm_ctrl3, 0x10, 0x00);
        if serie_52xa {
            self.poner(RTS524A_PME_FORCE_CTL, REG_EFUSE_POWER_MASK, REG_EFUSE_POWEROFF);
        }
    }

    /// Lee un byte de los fusibles de los RTS524A y RTS525A.
    fn fusible_52xa(&mut self, direccion: u8) -> u8 {
        self.poner(RTS525A_EFUSE_ADD, REG_EFUSE_ADD_MASK, direccion);
        self.poner(RTS525A_EFUSE_CTL, REG_EFUSE_ENABLE | REG_EFUSE_MODE, REG_EFUSE_ENABLE);
        let _ = espera::hasta(10_000, || self.leer(RTS525A_EFUSE_CTL) & 0x80 == 0 || self.ausente);
        self.leer(RTS525A_EFUSE_DATA)
    }

    /// Los identificadores PCI hacia el espacio de autocarga.
    fn identidad_a_autocarga(&mut self) {
        let v = self.config32(0).to_le_bytes();
        for (i, b) in v.into_iter().enumerate() {
            self.poner(AUTOLOAD_CFG_BASE + 4 + i as u16, 0xFF, b);
        }
    }

    fn fusibles_a_autocarga(&mut self) {
        if self.leer(RESET_LOAD_REG) & 0x02 == 0 {
            self.poner(AUTOLOAD_CFG_BASE, 0xFF, 0x80);
            self.identidad_a_autocarga();
            return;
        }
        if self.leer(RTS525A_BIOS_CFG) & RTS525A_LOAD_BIOS_FLAG != 0 {
            self.poner(RTS525A_BIOS_CFG, RTS525A_LOAD_BIOS_FLAG, RTS525A_CLEAR_BIOS_FLAG);
            self.poner(RTS524A_PME_FORCE_CTL, REG_EFUSE_POWER_MASK, REG_EFUSE_POWERON);
            espera::pausa_ms(1);
        } else if self.leer(RTS524A_PME_FORCE_CTL) & REG_EFUSE_BYPASS != 0 {
            return;
        }
        self.poner(RTS524A_PME_FORCE_CTL, REG_EFUSE_BYPASS | REG_EFUSE_POR, REG_EFUSE_POR);
        espera::pausa_us(1);
        let v = self.fusible_52xa(0x00);
        let cuantos = v & 0x0F;
        let con_identidad = v & 0x10 != 0;
        if con_identidad {
            for i in 0..4u8 {
                let b = self.fusible_52xa(0x04 + i);
                self.poner(AUTOLOAD_CFG_BASE + 4 + u16::from(i), 0xFF, b);
            }
        } else {
            self.identidad_a_autocarga();
        }
        let desde = if con_identidad { 0x08 } else { 0x04 };
        for i in 0..cuantos * 4 {
            let b = self.fusible_52xa(desde + i);
            self.poner(AUTOLOAD_CFG_BASE + 8 + u16::from(i), 0xFF, b);
        }
        self.poner(AUTOLOAD_CFG_BASE, 0xFF, (cuantos & 0x7F) | 0x80);
        self.poner(RTS524A_PME_FORCE_CTL, REG_EFUSE_BYPASS | REG_EFUSE_POR, REG_EFUSE_BYPASS);
    }

    fn propio_524a(&mut self) {
        self.propio_5249();
        self.poner(FUNC_FORCE_CTL, FORCE_ASPM_L1_EN, FORCE_ASPM_L1_EN);
        self.poner(PM_EVENT_DEBUG, PME_DEBUG_0, PME_DEBUG_0);
        self.poner(LDO_VCC_CFG1, LDO_VCC_LMT_EN, LDO_VCC_LMT_EN);
        self.poner(PCLK_CTL, PCLK_MODE_SEL, PCLK_MODE_SEL);
        if self.version == 0 {
            self.poner(LDO_DV18_CFG, LDO_DV18_SR_MASK, LDO_DV18_SR_DF);
            self.poner(LDO_VCC_CFG1, LDO_VCC_REF_TUNE_MASK, LDO_VCC_REF_1V2);
            self.poner(LDO_VIO_CFG, LDO_VIO_REF_TUNE_MASK, LDO_VIO_REF_1V2);
            self.poner(LDO_VIO_CFG, LDO_VIO_SR_MASK, LDO_VIO_SR_DF);
            self.poner(LDO_DV12S_CFG, LDO_REF12_TUNE_MASK, LDO_REF12_TUNE_DF);
            self.poner(SD40_LDO_CTL1, SD40_VIO_TUNE_MASK, SD40_VIO_TUNE_1V7);
        }
    }

    fn propio_525a(&mut self) {
        self.propio_5249();
        self.poner(RTS5250_CLK_CFG3, RTS525A_CFG_MEM_PD, RTS525A_CFG_MEM_PD);
        self.poner(PCLK_CTL, PCLK_MODE_SEL, PCLK_MODE_SEL);
        if self.version == 0 {
            self.poner(L1SUB_CONFIG2, L1SUB_AUTO_CFG, L1SUB_AUTO_CFG);
            self.poner(RREF_CFG, RREF_VBGSEL_MASK, RREF_VBGSEL_1V25);
            self.poner(LDO_VIO_CFG, LDO_VIO_TUNE_MASK, LDO_VIO_1V7);
            self.poner(LDO_DV12S_CFG, LDO_D12_TUNE_MASK, LDO_D12_TUNE_DF);
            self.poner(LDO_AV12S_CFG, LDO_AV12S_TUNE_MASK, LDO_AV12S_TUNE_DF);
            self.poner(LDO_VCC_CFG0, LDO_VCC_LMTVTH_MASK, LDO_VCC_LMTVTH_2A);
            self.poner(OOBS_CONFIG, OOBS_AUTOK_DIS | OOBS_VAL_MASK, 0x89);
        }
    }

    fn ahorro_5260(&mut self) {
        let e = self.enlace;
        let l1_1 = e.aspm_l1_1 || e.pm_l1_1;
        let l1_2 = e.aspm_l1_2 || e.pm_l1_2;
        self.poner(ASPM_FORCE_CTL, 0xFF, 0);
        if l1_2 {
            self.poner(PWR_GLOBAL_CTRL, 0xFF, PCIE_L1_2_EN);
            let v = RTS5260_DVCC_OCP_EN | RTS5260_DVCC_OCP_CL_EN;
            self.poner(RTS5260_DVCC_CTRL, v, v);
            self.poner(PWR_FE_CTL, 0xFF, PCIE_L1_2_PD_FE_EN);
        } else if l1_1 {
            self.poner(PWR_GLOBAL_CTRL, 0xFF, PCIE_L1_1_EN);
            self.poner(PWR_FE_CTL, 0xFF, PCIE_L1_1_PD_FE_EN);
        } else {
            self.poner(PWR_GLOBAL_CTRL, 0xFF, PCIE_L1_0_EN);
            self.poner(PWR_FE_CTL, 0xFF, PCIE_L1_0_PD_FE_EN);
        }
        for (r, v) in [
            (CFG_L1_0_PCIE_DPHY_RET_VALUE, CFG_L1_0_RET_VALUE_DEFAULT),
            (CFG_L1_0_PCIE_MAC_RET_VALUE, CFG_L1_0_RET_VALUE_DEFAULT),
            (CFG_L1_0_CRC_SD30_RET_VALUE, CFG_L1_0_RET_VALUE_DEFAULT),
            (CFG_L1_0_CRC_SD40_RET_VALUE, CFG_L1_0_RET_VALUE_DEFAULT),
            (CFG_L1_0_SYS_RET_VALUE, CFG_L1_0_RET_VALUE_DEFAULT),
            (CFG_PCIE_APHY_OFF_0, CFG_PCIE_APHY_OFF_0_DEFAULT),
            (CFG_PCIE_APHY_OFF_1, CFG_PCIE_APHY_OFF_1_DEFAULT),
            (CFG_PCIE_APHY_OFF_2, CFG_PCIE_APHY_OFF_2_DEFAULT),
            (CFG_PCIE_APHY_OFF_3, CFG_PCIE_APHY_OFF_3_DEFAULT),
            (PWC_CDR, PWC_CDR_DEFAULT),
            (CFG_LP_FPWM_VALUE, CFG_LP_FPWM_VALUE_DEFAULT),
            (CFG_L1_0_CRC_MISC_RET_VALUE, CFG_L1_0_CRC_MISC_RET_VALUE_DEFAULT),
        ] {
            self.poner(r, 0xFF, v);
        }
    }

    fn propio_5260(&mut self) {
        self.poner(CLK_DIV, 0x7F, 0x07);
        self.poner(SSC_DIV_N_0, 0xFF, 0x5D);
        self.ahorro_5260();
        self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
        self.poner(RTS5260_AUTOLOAD_CFG4, 0xFF, RTS5260_MIMO_DISABLE);
        self.poner(LDO_VCC_CFG0, RTS5260_DVCC_TUNE_MASK, RTS5260_DVCC_33);
        self.poner(PCLK_CTL, PCLK_MODE_SEL, PCLK_MODE_SEL);
        self.poner(L1SUB_CONFIG1, AUX_CLK_ACTIVE_SEL_MASK, MAC_CKSW_DONE);
        self.poner(L1SUB_CONFIG3, 0xFF, 0x00);
        self.poner(PM_CLK_FORCE_CTL, CLK_PM_EN, CLK_PM_EN);
        self.poner(PWD_SUSPEND_EN, 0xFF, 0xFF);
        self.poner(PWR_GATE_CTRL, PWR_GATE_EN, PWR_GATE_EN);
        self.poner(REG_VREF, PWD_SUSPND_EN, PWD_SUSPND_EN);
        self.poner(RBCTL, U_AUTO_DMA_EN_MASK, 0);
        let v = if self.ajustes.ranura_invertida { 0xB0 } else { 0x80 };
        self.poner(PETXCFG, 0xB0, v);
        self.poner(OBFF_CFG, OBFF_EN_MASK, 0);
        self.preparar_ocp();
        self.clkreq();
        self.poner(self.ajustes.pm_ctrl3, 0x10, 0x00);
    }

    /// Los ajustes del equipo de los RTS5261 y RTS5264: si los fusibles valen,
    /// salen de la configuración original o de su copia.
    fn registros_de_ajuste(&mut self, validez: u8) -> Option<(u32, u32)> {
        let v = (self.config32(PCR_SETTING_REG2) >> 16) & 3;
        match validez {
            2 | 3 if v == 3 => Some((PCR_SETTING_REG1, PCR_SETTING_REG2)),
            2 | 3 => Some((PCR_SETTING_REG4, PCR_SETTING_REG5)),
            0 => Some((PCR_SETTING_REG1, PCR_SETTING_REG2)),
            _ => None,
        }
    }

    /// Guarda los ajustes para que sobrevivan a un reinicio del enlace.
    fn copiar_ajustes(&mut self, lval1: u32, lval2: u32) {
        let b1 = lval1.to_le_bytes();
        let b2 = lval2.to_le_bytes();
        for (i, b) in b1.into_iter().chain(b2.into_iter().take(3)).enumerate() {
            self.poner(AUTOLOAD_CFG_BASE + 0x0C + i as u16, 0xFF, b);
        }
        self.config_poner32(PCR_SETTING_REG4, lval1);
        self.config_poner32(PCR_SETTING_REG5, lval2 & 0x00FF_FFFF);
    }

    /// Byte 0 de los fusibles de los RTS5261 y RTS5264.
    fn fusibles_526x(&mut self) -> u8 {
        self.poner(RTS5261_REG_PME_FORCE_CTL, REG_EFUSE_POR | REG_EFUSE_POWER_MASK, REG_EFUSE_POR | REG_EFUSE_POWERON);
        espera::pausa_us(1);
        self.poner(RTS5261_EFUSE_ADDR, RTS5261_EFUSE_ADDR_MASK, 0x00);
        self.poner(RTS5261_EFUSE_CTL, RTS5261_EFUSE_ENABLE | RTS5261_EFUSE_MODE_MASK, RTS5261_EFUSE_ENABLE);
        let _ = espera::hasta(10_000, || self.leer(RTS5261_EFUSE_CTL) & 0x80 == 0 || self.ausente);
        let v = self.leer(RTS5261_EFUSE_READ_DATA);
        self.poner(RTS5261_REG_PME_FORCE_CTL, REG_EFUSE_POR, 0);
        v
    }

    fn ajustes_5261(&mut self) {
        let validez = (self.fusibles_526x() & 0x0C) >> 2;
        let Some((r1, r2)) = self.registros_de_ajuste(validez) else {
            return;
        };
        let lval2 = self.config32(r2);
        if lval2 == u32::MAX || lval2 & 0x1_0000 == 0 {
            self.ajustes.sin_mmc = true;
            return;
        }
        if lval2 & 0x10 == 0 {
            self.ajustes.sin_mmc = true;
        }
        self.ajustes.rtd3 = lval2 & 0x08 != 0;
        self.ajustes.ranura_invertida = lval2 & 0x04 != 0;
        let lval1 = self.config32(r1);
        self.ajustes.fuerza_18 = ((lval1 >> 22) & 3) as u8;
        self.ajustes.fuerza_33 = ((lval1 >> 16) & 3) as u8;
        if r1 == PCR_SETTING_REG1 {
            self.copiar_ajustes(lval1, lval2);
        }
    }

    fn ajustes_5264(&mut self) {
        let f = self.fusibles_526x();
        let largo = (f & 0x70) >> 4;
        let validez = (f & 0x0C) >> 2;
        if self.version == 2 {
            self.config_poner32(0x718, 0x0007_C000);
            self.poner(AUTOLOAD_CFG_BASE, 0xFF, 0x88);
            let phy = self.phy_leer(phy::PHY_REV0) & 0xFFFD;
            // Valores de autocarga que los fusibles vacíos no traen.
            if largo == 0 {
                self.poner(RTS5264_FW_CFG_INFO2, 0x0F, 0x0F);
                for (i, v) in [
                    0x79, 0xFF, 0x3D, 0xFE, 0x5B, 0xFF, 0x3E, 0xFE, 0x00, 0xFF, 0x3F, 0xFE, 0x81, 0xFF, 0x3C, 0xFE,
                ]
                .into_iter()
                .enumerate()
                {
                    self.poner(AUTOLOAD_CFG_BASE + 0x14 + i as u16, 0xFF, v);
                }
            }
            let [bajo, alto] = phy.to_le_bytes();
            for (i, v) in [0x79, 0x5B, 0x00, 0x40, bajo, alto, 0x19, 0x40, 0x20, 0xDA, 0x0A, 0x40, 0x20, 0xD2, 0x0A, 0x40]
                .into_iter()
                .enumerate()
            {
                self.poner(AUTOLOAD_CFG_BASE + 0x24 + i as u16, 0xFF, v);
            }
        } else {
            self.poner(AUTOLOAD_CFG_BASE, 0x80, 0x80);
        }
        let Some((r1, r2)) = self.registros_de_ajuste(validez) else {
            return;
        };
        let lval2 = self.config32(r2);
        if lval2 == u32::MAX || lval2 & 0x1_0000 == 0 {
            return;
        }
        self.ajustes.rtd3 = lval2 & 0x08 != 0;
        if lval2 & 0x04 != 0 {
            if self.version > 2 {
                self.ajustes.cd_invertida = true;
            } else {
                self.ajustes.ranura_invertida = true;
            }
        }
        if lval2 & 0x8000 != 0 && self.version > 2 {
            self.ajustes.seguro_invertido = true;
        }
        let lval1 = self.config32(r1);
        self.ajustes.fuerza_18 = ((lval1 >> 22) & 3) as u8;
        self.ajustes.fuerza_33 = ((lval1 >> 16) & 3) as u8;
        if r1 == PCR_SETTING_REG1 {
            self.copiar_ajustes(lval1, lval2);
        }
    }

    fn propio_5261(&mut self) {
        self.poner(RTS5261_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, CD_RESUME_EN_MASK);
        self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
        self.ajustes_5261();
        self.poner(RTS5261_REG_PME_FORCE_CTL, REG_EFUSE_POWER_MASK, REG_EFUSE_POWEROFF);
        self.poner(L1SUB_CONFIG1, AUX_CLK_ACTIVE_SEL_MASK, MAC_CKSW_DONE);
        self.poner(L1SUB_CONFIG3, 0xFF, 0);
        if self.version > 1 {
            let v = self.r.leer32(RTSX_DUM_REG);
            self.r.escribir32(RTSX_DUM_REG, v | 1);
        }
        self.poner(RTS5261_AUTOLOAD_CFG4, RTS5261_AUX_CLK_16M_EN, 0);
        self.poner(RTS5261_AUTOLOAD_CFG4, RTS5261_FORCE_PRSNT_LOW, 0);
        self.comunes_526x();
        self.poner(PM_EVENT_DEBUG, PME_DEBUG_0, PME_DEBUG_0);
        self.poner(PM_CLK_FORCE_CTL, CLK_PM_EN, CLK_PM_EN);
        self.poner(OLT_LED_CTL, 0x0F, 0x02);
        self.fuerzas(false);
        let v = if self.ajustes.ranura_invertida { 0x30 } else { 0x00 };
        self.poner(PETXCFG, 0x30, v);
        self.clkreq();
        self.poner(PWD_SUSPEND_EN, 0xFF, 0xFB);
        self.reposo_profundo();
        self.poner(RTS5261_FW_CTL, RTS5261_INFORM_RTD3_COLD, 0);
    }

    fn comunes_526x(&mut self) {
        self.poner(FUNC_FORCE_CTL, FUNC_FORCE_UPME_XMT_DBG, FUNC_FORCE_UPME_XMT_DBG);
        self.poner(PCLK_CTL, PCLK_MODE_SEL, PCLK_MODE_SEL);
    }

    /// El reposo profundo (RTD3) de los RTS5261 y RTS5228.
    fn reposo_profundo(&mut self) {
        let pm3 = self.ajustes.pm_ctrl3;
        if self.ajustes.rtd3 {
            self.poner(pm3, 0x01, 0x01);
            self.poner(RTS5261_REG_PME_FORCE_CTL, FORCE_PM_CONTROL | FORCE_PM_VALUE, FORCE_PM_CONTROL | FORCE_PM_VALUE);
        } else {
            self.poner(pm3, 0x01, 0x00);
            self.poner(RTS5261_REG_PME_FORCE_CTL, FORCE_PM_CONTROL | FORCE_PM_VALUE, FORCE_PM_CONTROL);
        }
        self.poner(pm3, D3_DELINK_MODE_EN, 0x00);
    }

    fn propio_5228(&mut self) {
        self.poner(RTS5228_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, CD_RESUME_EN_MASK);
        let sin_subestados = !self.enlace.algun_subestado();
        self.sondeo_oobs(sin_subestados);
        self.poner(ASPM_FORCE_CTL, 0xFF, 0);
        self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
        self.poner(L1SUB_CONFIG1, AUX_CLK_ACTIVE_SEL_MASK, MAC_CKSW_DONE);
        self.poner(L1SUB_CONFIG3, 0xFF, 0);
        self.comunes_526x();
        self.poner(PM_EVENT_DEBUG, PME_DEBUG_0, PME_DEBUG_0);
        self.poner(PM_CLK_FORCE_CTL, CLK_PM_EN, CLK_PM_EN);
        self.poner(OLT_LED_CTL, 0x0F, 0x02);
        self.fuerzas(false);
        self.polaridad();
        self.clkreq();
        self.poner(PWD_SUSPEND_EN, 0xFF, 0xFB);
        self.reposo_profundo();
    }

    fn propio_5264(&mut self) {
        self.poner(RTS5264_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, CD_RESUME_EN_MASK);
        self.poner(REG_VREF, PWD_SUSPND_EN, PWD_SUSPND_EN);
        let sin_subestados = !self.enlace.algun_subestado();
        self.sondeo_oobs(sin_subestados);
        self.poner(ASPM_FORCE_CTL, 0xFF, 0);
        self.latencia_ltr(LTR_ACTIVE_LATENCY_DEF);
        self.ajustes_5264();
        self.poner(RTS5264_REG_PME_FORCE_CTL, REG_EFUSE_POWER_MASK, REG_EFUSE_POWEROFF);
        self.poner(RTS5264_AUTOLOAD_CFG2, RTS5264_CHIP_RST_N_SEL, 0);
        self.poner(RTS5264_REG_LDO12_CFG, RTS5264_LDO12_SR_MASK, RTS5264_LDO12_SR_0_0_MS);
        self.poner(CDGW, 0xFF, 0x01);
        self.poner(RTS5264_CKMUX_MBIAS_PWR, RTS5264_POW_CKMUX, RTS5264_POW_CKMUX);
        self.poner(
            RTS5264_CMD_OE_START_EARLY,
            RTS5264_CMD_OE_EARLY_EN | RTS5264_CMD_OE_EARLY_CYCLE_MASK,
            RTS5264_CMD_OE_EARLY_EN,
        );
        self.poner(
            RTS5264_DAT_OE_START_EARLY,
            RTS5264_DAT_OE_EARLY_EN | RTS5264_DAT_OE_EARLY_CYCLE_MASK,
            RTS5264_DAT_OE_EARLY_EN,
        );
        self.poner(SSC_DIV_N_0, 0xFF, 0x5D);
        self.poner(RTS5264_PWR_CUT, RTS5264_CFG_MEM_PD, RTS5264_CFG_MEM_PD);
        self.poner(L1SUB_CONFIG1, AUX_CLK_ACTIVE_SEL_MASK, MAC_CKSW_DONE);
        self.poner(L1SUB_CONFIG3, 0xFF, 0);
        self.poner(RTS5264_AUTOLOAD_CFG4, RTS5264_AUX_CLK_16M_EN, 0);
        self.poner(RTS5264_AUTOLOAD_CFG4, RTS5264_FORCE_PRSNT_LOW, 0);
        self.poner(PCLK_CTL, PCLK_MODE_SEL, PCLK_MODE_SEL);
        self.poner(OLT_LED_CTL, 0x0F, 0x02);
        self.fuerzas(false);
        self.polaridad();
        self.clkreq();
        self.poner(PWD_SUSPEND_EN, 0xFF, 0xFF);
        self.poner(RBCTL, U_AUTO_DMA_EN_MASK, 0);
        self.poner(RTS5264_AUTOLOAD_CFG4, RTS5264_F_HIGH_RC_MASK, RTS5264_F_HIGH_RC_400K);
        let pm3 = self.ajustes.pm_ctrl3;
        self.poner(pm3, 0x01, 0x00);
        let v = if self.ajustes.rtd3 { 0 } else { FORCE_PM_CONTROL };
        self.poner(RTS5264_REG_PME_FORCE_CTL, FORCE_PM_CONTROL | FORCE_PM_VALUE, v);
        self.poner(pm3, D3_DELINK_MODE_EN, 0x00);
        self.poner(RTS5264_FW_CTL, RTS5264_INFORM_RTD3_COLD, 0);
    }

    // ---- voltajes y alimentación ---------------------------------------------

    /// La fuerza de salida para señales a 1,8 V (`bajo`) o a 3,3 V.
    pub fn fuerzas(&mut self, bajo: bool) {
        let indice = if bajo { self.ajustes.fuerza_18 } else { self.ajustes.fuerza_33 };
        let tabla = match self.modelo {
            Modelo::R5227 | Modelo::R522a => &FUERZA_5227,
            Modelo::R5249 | Modelo::R524a | Modelo::R525a => &FUERZA_5249,
            Modelo::R5260 => &FUERZA_5260,
            Modelo::R5261 => &FUERZA_5261,
            Modelo::R5228 => &FUERZA_5228,
            Modelo::R5264 => &FUERZA_5264,
            // Los primeros llevan el valor tal cual en un solo registro.
            _ => {
                self.poner(SD30_DRIVE_SEL, 0x07, indice);
                return;
            }
        };
        let f = if bajo { tabla.1 } else { tabla.0 }[usize::from(indice & 3)];
        self.poner(SD30_CLK_DRIVE_SEL, 0xFF, f[0]);
        self.poner(SD30_CMD_DRIVE_SEL, 0xFF, f[1]);
        self.poner(SD30_DAT_DRIVE_SEL, 0xFF, f[2]);
    }

    /// Pasa las señales a 1,8 V (`bajo`) o a 3,3 V.
    pub fn voltaje_de_senal(&mut self, bajo: bool) {
        use crate::registros::phy::*;
        let pad = if bajo { SD_IO_USING_1V8 } else { 0 };
        match self.modelo {
            Modelo::R5209 | Modelo::R5229 => {
                self.fuerzas(bajo);
                self.phy_poner(PHY_TUNE, if bajo { 0x4C64 } else { 0x4FE4 });
            }
            m if m.es_8411() => {
                self.fuerzas(bajo);
                let (corrimiento, asic_18) = if m == Modelo::R5286 {
                    (BPP_TUNED18_SHIFT_8402, BPP_ASIC_2V0)
                } else {
                    (BPP_TUNED18_SHIFT_8411, BPP_ASIC_1V8)
                };
                let mascara = (BPP_REG_TUNED18 << corrimiento) | BPP_PAD_MASK;
                let v = if bajo { (asic_18 << corrimiento) | BPP_PAD_1V8 } else { (BPP_ASIC_3V3 << corrimiento) | BPP_PAD_3V3 };
                self.poner(LDO_CTL, mascara, v);
            }
            Modelo::R5227 => {
                if bajo {
                    self.phy_poner(PHY_BACR, 0x3C02);
                    self.phy_poner(PHY_TUNE, 0x4CA4);
                } else {
                    self.phy_poner(PHY_TUNE, 0x4FE4);
                }
                self.fuerzas(bajo);
            }
            Modelo::R522a => {
                if bajo {
                    self.phy_poner(PHY_BACR, 0x3C02);
                    self.phy_poner(PHY_TUNE, 0x54A4);
                } else {
                    self.phy_poner(PHY_TUNE, 0x57E4);
                }
                self.fuerzas(bajo);
            }
            Modelo::R5249 | Modelo::R524a => {
                if !bajo {
                    self.phy_cambiar(PHY_TUNE, PHY_TUNE_VOLTAGE_MASK, PHY_TUNE_VOLTAGE_3V3);
                } else if self.modelo == Modelo::R5249 {
                    self.phy_cambiar(PHY_BACR, PHY_BACR_BASIC_MASK, 0);
                    self.phy_cambiar(PHY_TUNE, PHY_TUNE_VOLTAGE_MASK, PHY_TUNE_D18_1V7);
                } else {
                    self.phy_cambiar(PHY_TUNE, PHY_TUNE_VOLTAGE_MASK, PHY_TUNE_D18_1V8);
                }
                self.fuerzas(bajo);
            }
            Modelo::R525a => {
                self.poner(LDO_CONFIG2, LDO_D3318_MASK, if bajo { LDO_D3318_18V } else { LDO_D3318_33V });
                self.poner(SD_PAD_CTL, SD_IO_USING_1V8, pad);
                self.fuerzas(bajo);
            }
            Modelo::R5260 => {
                self.poner(LDO_CONFIG2, DV331812_VDD1, DV331812_VDD1);
                self.poner(LDO_DV18_CFG, DV331812_MASK, if bajo { DV331812_17 } else { DV331812_33 });
                self.poner(SD_PAD_CTL, SD_IO_USING_1V8, pad);
                self.fuerzas(bajo);
            }
            Modelo::R5261 | Modelo::R5228 => {
                // Mismos registros y bits en los dos.
                self.poner(RTS5261_CARD_PWR_CTL, RTS5261_PUPDC, RTS5261_PUPDC);
                let v = self.phy_leer(PHY_TUNE);
                self.phy_poner(PHY_TUNE, if bajo { v & !PHY_TUNE_SDBUS_33 } else { v | PHY_TUNE_SDBUS_33 });
                self.poner(RTS5261_DV3318_CFG, RTS5261_DV3318_TUNE_MASK, if bajo { RTS5261_DV3318_18 } else { RTS5261_DV3318_33 });
                self.poner(SD_PAD_CTL, SD_IO_USING_1V8, pad);
                self.fuerzas(bajo);
            }
            Modelo::R5264 => {
                self.poner(RTS5264_CARD_PWR_CTL, RTS5264_PUPDC, RTS5264_PUPDC);
                let referencia = if bajo { RTS5264_TUNE_REF_LDO3318_DFT } else { RTS5264_TUNE_REF_LDO3318 };
                self.poner(RTS5264_LDO1233318_POW_CTL, RTS5264_TUNE_REF_LDO3318, referencia);
                self.poner(RTS5264_DV3318_CFG, RTS5264_DV3318_TUNE_MASK, if bajo { RTS5264_DV3318_18 } else { RTS5264_DV3318_33 });
                self.poner(SD_PAD_CTL, SD_IO_USING_1V8, pad);
                self.fuerzas(bajo);
            }
            Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => {}
        }
    }

    /// Alimenta la tarjeta (en dos pasos, sin pico de corriente).
    pub fn alimentar(&mut self) {
        match self.modelo {
            Modelo::R5209 => {
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_PARTIAL_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x04);
                espera::pausa_us(150);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x00);
            }
            Modelo::R5229 => {
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_PARTIAL_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x02);
                espera::pausa_us(150);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x06);
            }
            Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => {
                self.poner(CARD_PWR_CTL, BPP_POWER_MASK, BPP_POWER_5_PERCENT_ON);
                self.poner(LDO_CTL, BPP_LDO_POWB, BPP_LDO_SUSPEND);
                for paso in [BPP_POWER_10_PERCENT_ON, BPP_POWER_15_PERCENT_ON, BPP_POWER_ON] {
                    espera::pausa_us(150);
                    self.poner(CARD_PWR_CTL, BPP_POWER_MASK, paso);
                }
                self.poner(LDO_CTL, BPP_LDO_POWB, BPP_LDO_ON);
            }
            Modelo::R5227 | Modelo::R522a => {
                self.sobrecorriente(true);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_PARTIAL_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x02);
                espera::pausa_ms(20);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x06);
                self.poner(CARD_OE, SD_OUTPUT_EN, SD_OUTPUT_EN);
                self.poner(CARD_OE, MS_OUTPUT_EN, MS_OUTPUT_EN);
            }
            Modelo::R5249 | Modelo::R524a | Modelo::R525a => {
                if self.modelo == Modelo::R525a {
                    self.poner(LDO_VCC_CFG1, LDO_VCC_TUNE_MASK, LDO_VCC_3V3);
                }
                self.sobrecorriente(true);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_VCC_PARTIAL_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x02);
                espera::pausa_ms(5);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_VCC_POWER_ON);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x06);
            }
            Modelo::R5260 => {
                self.sobrecorriente(true);
                self.poner(LDO_CONFIG2, DV331812_VDD1, DV331812_VDD1);
                self.poner(LDO_VCC_CFG0, RTS5260_DVCC_TUNE_MASK, RTS5260_DVCC_33);
                self.poner(LDO_VCC_CFG1, LDO_POW_SDVDD1_MASK, LDO_POW_SDVDD1_ON);
                self.poner(LDO_CONFIG2, DV331812_POWERON, DV331812_POWERON);
                espera::pausa_ms(20);
                self.temporizacion_sd30();
                self.reposo_del_motor_sd();
                self.poner(REG_PRE_RW_MODE, EN_INFINITE_MODE, 0);
            }
            Modelo::R5261 | Modelo::R5264 => {
                // Mismos registros y bits en los dos.
                self.sobrecorriente(true);
                self.poner(REG_CRC_DUMMY_0, CFG_SD_POW_AUTO_PD, CFG_SD_POW_AUTO_PD);
                self.poner(RTS5261_LDO1_CFG1, RTS5261_LDO1_TUNE_MASK, RTS5261_LDO1_33);
                self.poner(RTS5261_LDO1233318_POW_CTL, RTS5261_LDO1_POWERON, RTS5261_LDO1_POWERON);
                self.poner(RTS5261_LDO1233318_POW_CTL, RTS5261_LDO3318_POWERON, RTS5261_LDO3318_POWERON);
                espera::pausa_ms(20);
                self.poner(CARD_OE, SD_OUTPUT_EN, SD_OUTPUT_EN);
                self.reposo_del_motor_sd();
                self.temporizacion_sd30();
            }
            Modelo::R5228 => {
                self.sobrecorriente(true);
                self.poner(REG_CRC_DUMMY_0, CFG_SD_POW_AUTO_PD, CFG_SD_POW_AUTO_PD);
                self.poner(RTS5228_LDO1_CFG1, RTS5228_LDO1_TUNE_MASK, RTS5228_LDO1_33);
                self.poner(RTS5228_LDO1233318_POW_CTL, RTS5228_LDO1_POWERON_MASK, RTS5228_LDO1_SOFTSTART);
                espera::pausa_ms(2);
                self.poner(RTS5228_LDO1233318_POW_CTL, RTS5228_LDO1_POWERON_MASK, RTS5228_LDO1_FULLON);
                self.poner(RTS5228_LDO1233318_POW_CTL, RTS5228_LDO3318_POWERON, RTS5228_LDO3318_POWERON);
                espera::pausa_ms(20);
                self.poner(CARD_OE, SD_OUTPUT_EN, SD_OUTPUT_EN);
                self.reposo_del_motor_sd();
                self.temporizacion_sd30();
            }
        }
    }

    fn reposo_del_motor_sd(&mut self) {
        self.poner(SD_CFG1, 0xFF, SD_CLK_DIVIDE_128 | SD_20_MODE | SD_BUS_WIDTH_1BIT);
        self.poner(SD_SAMPLE_POINT_CTL, 0xFF, SD20_RX_POS_EDGE);
        self.poner(SD_PUSH_POINT_CTL, 0xFF, 0);
        self.poner(CARD_STOP, SD_STOP | SD_CLR_ERR, SD_STOP | SD_CLR_ERR);
        self.poner(SD_CFG3, SD30_CLK_END_EN, 0);
        self.poner(REG_SD_STOP_SDCLK_CFG, SD30_CLK_STOP_CFG_EN | SD30_CLK_STOP_CFG1 | SD30_CLK_STOP_CFG0, 0);
    }

    fn temporizacion_sd30(&mut self) {
        self.poner(SD_CFG1, SD_MODE_SELECT_MASK | SD_ASYNC_FIFO_NOT_RST, SD_30_MODE | SD_ASYNC_FIFO_NOT_RST);
        self.poner(CLK_CTL, CLK_LOW_FREQ, CLK_LOW_FREQ);
        self.poner(CARD_CLK_SOURCE, 0xFF, CRC_VAR_CLK0 | SD30_FIX_CLK | SAMPLE_VAR_CLK1);
        self.poner(CLK_CTL, CLK_LOW_FREQ, 0);
    }

    pub fn cortar_alimentacion(&mut self) {
        match self.modelo {
            Modelo::R5209 => {
                self.poner(CARD_PWR_CTL, SD_POWER_MASK | PMOS_STRG_MASK, SD_POWER_OFF | PMOS_STRG_400MA);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x06);
            }
            Modelo::R5229 => {
                self.poner(CARD_PWR_CTL, SD_POWER_MASK | PMOS_STRG_MASK, SD_POWER_OFF | PMOS_STRG_400MA);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x00);
            }
            Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => {
                self.poner(CARD_PWR_CTL, BPP_POWER_MASK, BPP_POWER_OFF);
                self.poner(LDO_CTL, BPP_LDO_POWB, BPP_LDO_SUSPEND);
            }
            Modelo::R5227 | Modelo::R522a => {
                self.sobrecorriente(false);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK | PMOS_STRG_MASK, SD_POWER_OFF | PMOS_STRG_400MA);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x00);
            }
            Modelo::R5249 | Modelo::R524a | Modelo::R525a => {
                self.sobrecorriente(false);
                self.poner(CARD_PWR_CTL, SD_POWER_MASK, SD_POWER_OFF);
                self.poner(PWR_GATE_CTRL, LDO3318_PWR_MASK, 0x00);
            }
            Modelo::R5260 => {
                self.frenar();
                self.voltaje_de_senal(false);
                self.poner(LDO_VCC_CFG1, LDO_POW_SDVDD1_MASK, LDO_POW_SDVDD1_OFF);
                self.poner(LDO_CONFIG2, DV331812_POWERON, DV331812_POWEROFF);
                self.sobrecorriente(false);
            }
            Modelo::R5261 | Modelo::R5228 | Modelo::R5264 => {
                self.frenar();
                self.voltaje_de_senal(false);
                // El registro de alimentación es el mismo en los tres.
                self.poner(RTS5261_LDO1233318_POW_CTL, RTS5261_LDO_POWERON_MASK, 0);
                self.poner(REG_CRC_DUMMY_0, CFG_SD_POW_AUTO_PD, 0);
                self.sobrecorriente(false);
            }
        }
    }

    // ---- sobrecorriente -------------------------------------------------------

    fn preparar_ocp(&mut self) {
        if !self.ajustes.ocp {
            return;
        }
        let umbral = self.ajustes.ocp_umbral;
        let filtro = self.ajustes.ocp_filtro;
        match self.modelo {
            Modelo::R5260 => {
                self.poner(RTS5260_DVCC_CTRL, RTS5260_DVCC_OCP_THD_MASK, umbral);
                self.poner(RTS5260_DV331812_CFG, RTS5260_DV331812_OCP_THD_MASK, RTS5260_DV331812_OCP_THD_270);
                self.poner(REG_OCPGLITCH, SD_OCP_GLITCH_MASK, filtro);
                let v = RTS5260_DVCC_OCP_EN | RTS5260_DVCC_OCP_CL_EN;
                self.poner(RTS5260_DVCC_CTRL, v, v);
            }
            Modelo::R5261 => {
                let v = RTS5261_LDO1_OCP_EN | RTS5261_LDO1_OCP_LMT_EN;
                self.poner(RTS5261_LDO1_CFG0, v, v);
                self.poner(RTS5261_LDO1_CFG0, RTS5261_LDO1_OCP_THD_MASK, umbral);
                self.poner(RTS5261_LDO1_CFG0, RTS5261_LDO1_OCP_LMT_THD_MASK, RTS5261_LDO1_LMT_THD_2000);
                self.poner(REG_OCPGLITCH, SD_OCP_GLITCH_MASK, filtro);
            }
            Modelo::R5228 => {
                let v = RTS5228_LDO1_OCP_EN | RTS5228_LDO1_OCP_LMT_EN;
                self.poner(RTS5228_LDO1_CFG0, v, v);
                self.poner(RTS5228_LDO1_CFG0, RTS5228_LDO1_OCP_THD_MASK, umbral);
                self.poner(RTS5228_LDO1_CFG0, RTS5228_LDO1_OCP_LMT_THD_MASK, RTS5228_LDO1_LMT_THD_1500);
                self.poner(REG_OCPGLITCH, SD_OCP_GLITCH_MASK, filtro);
            }
            Modelo::R5264 => {
                self.poner(RTS5264_LDO1_CFG0, RTS5264_LDO1_OCP_THD_MASK, umbral);
                self.poner(RTS5264_LDO1_CFG0, RTS5264_LDO1_OCP_LMT_THD_MASK, RTS5264_LDO1_LMT_THD_2000);
                self.poner(RTS5264_LDO2_CFG0, RTS5264_LDO2_OCP_THD_MASK, RTS5264_LDO2_OCP_THD_950);
                self.poner(RTS5264_LDO2_CFG0, RTS5264_LDO2_OCP_LMT_THD_MASK, RTS5264_LDO2_LMT_THD_2000);
                self.poner(RTS5264_LDO3_CFG0, RTS5264_LDO3_OCP_THD_MASK, RTS5264_LDO3_OCP_THD_710);
                self.poner(RTS5264_LDO3_CFG0, RTS5264_LDO3_OCP_LMT_THD_MASK, RTS5264_LDO3_LMT_THD_1500);
                self.poner(RTS5264_OVP_DET, RTS5264_TUNE_VROV_MASK, RTS5264_TUNE_VROV_1V6);
                self.poner(REG_OCPGLITCH, SD_OCP_GLITCH_MASK | SDVIO_OCP_GLITCH_MASK, filtro);
                return;
            }
            _ => {
                self.poner(FPDCTL, OC_POWER_DOWN, 0);
                self.poner(REG_OCPPARA1, SD_OCP_TIME_MASK, SD_OCP_TIME_800);
                self.poner(REG_OCPPARA2, SD_OCP_THD_MASK, umbral);
                self.poner(REG_OCPGLITCH, SD_OCP_GLITCH_MASK, filtro);
            }
        }
        self.sobrecorriente(true);
    }

    /// Enciende o apaga la detección de sobrecorriente.
    pub fn sobrecorriente(&mut self, si: bool) {
        if !self.ajustes.ocp {
            return;
        }
        let basicos = SD_OCP_INT_EN | SD_DETECT_EN;
        match self.modelo {
            Modelo::R5260 => {
                self.poner(REG_OCPCTL, if si { 0xFF } else { basicos }, if si { basicos } else { 0 });
            }
            Modelo::R5261 | Modelo::R5228 => {
                // El LDO de los dos se maneja en el mismo registro y bits.
                let ldo = RTS5261_LDO1_OCP_EN | RTS5261_LDO1_OCP_LMT_EN;
                if si {
                    self.poner(RTS5261_LDO1_CFG0, ldo, ldo);
                    self.poner(REG_OCPCTL, 0xFF, basicos);
                } else {
                    self.poner(REG_OCPCTL, basicos, 0);
                    self.poner(RTS5261_LDO1_CFG0, ldo, 0);
                }
            }
            Modelo::R5264 => {
                let pares: [(u16, u8); 4] = [
                    (RTS5264_LDO1_CFG0, RTS5264_LDO1_OCP_EN | RTS5264_LDO1_OCP_LMT_EN),
                    (RTS5264_LDO2_CFG0, RTS5264_LDO2_OCP_EN | RTS5264_LDO2_OCP_LMT_EN),
                    (RTS5264_LDO3_CFG0, RTS5264_LDO3_OCP_EN | RTS5264_LDO3_OCP_LMT_EN),
                    (RTS5264_OVP_DET, RTS5264_POW_VDET),
                ];
                for (r, v) in pares {
                    self.poner(r, v, if si { v } else { 0 });
                }
                let ocp = basicos | SDVIO_OCP_INT_EN | SDVIO_DETECT_EN;
                let vdd3 = SD_VDD3_OCP_INT_EN | SD_VDD3_DETECT_EN;
                let ovp = RTS5264_OVP_INT_EN | RTS5264_OVP_DETECT_EN;
                for (r, v) in [(REG_OCPCTL, ocp), (RTS5264_OCP_VDD3_CTL, vdd3), (RTS5264_OVP_CTL, ovp)] {
                    self.poner(r, v, if si { v } else { 0 });
                }
            }
            _ => {
                if si {
                    self.poner(FPDCTL, OC_POWER_DOWN, 0);
                    self.poner(REG_OCPCTL, 0xFF, basicos);
                } else {
                    self.poner(REG_OCPCTL, basicos, 0);
                    self.poner(FPDCTL, OC_POWER_DOWN, OC_POWER_DOWN);
                }
            }
        }
    }

    fn bajar_sobrecorriente(&mut self) {
        let m1 = SD_OCP_INT_CLR | SD_OC_CLR;
        match self.modelo {
            Modelo::R5260 => {
                let m2 = DV3318_OCP_INT_CLR | DV3318_OCP_CLR;
                self.poner(REG_OCPCTL, m1, m1);
                self.poner(REG_DV3318_OCPCTL, m2, m2);
                espera::pausa_us(10);
                self.poner(REG_OCPCTL, m1, 0);
                self.poner(REG_DV3318_OCPCTL, m2, 0);
            }
            Modelo::R5264 => {
                let o = m1 | SDVIO_OCP_INT_CLR | SDVIO_OC_CLR;
                let v3 = SD_VDD3_OCP_INT_CLR | SD_VDD3_OC_CLR;
                let ov = RTS5264_OVP_INT_CLR | RTS5264_OVP_CLR;
                self.poner(REG_OCPCTL, o, o);
                self.poner(RTS5264_OCP_VDD3_CTL, v3, v3);
                self.poner(RTS5264_OVP_CTL, ov, ov);
                espera::pausa_ms(1);
                self.poner(REG_OCPCTL, o, 0);
                self.poner(RTS5264_OCP_VDD3_CTL, v3, 0);
                self.poner(RTS5264_OVP_CTL, ov, 0);
            }
            m => {
                self.poner(REG_OCPCTL, m1, m1);
                espera::pausa_us(if m.pll_nuevo() { 1000 } else { 100 });
                self.poner(REG_OCPCTL, m1, 0);
            }
        }
    }

    /// Tras la interrupción: si de verdad hay sobrecorriente o sobrevoltaje,
    /// corta la alimentación y devuelve los estados leídos.
    pub fn revisar_sobrecorriente(&mut self) -> Option<(u8, u8, u8)> {
        if !self.ajustes.ocp {
            return None;
        }
        let e1 = self.leer(REG_OCPSTAT);
        let (mut e2, mut e3) = (0, 0);
        let mut hay = e1 & (SD_OC_NOW | SD_OC_EVER) != 0;
        match self.modelo {
            Modelo::R5260 => {
                e2 = self.leer(REG_DV3318_OCPSTAT);
                hay |= e2 & (DV3318_OCP_NOW | DV3318_OCP_EVER) != 0;
            }
            Modelo::R5264 => {
                e2 = self.leer(RTS5264_OCP_VDD3_STS);
                e3 = self.leer(RTS5264_OVP_STS);
                hay |= e1 & (SDVIO_OC_NOW | SDVIO_OC_EVER) != 0
                    || e2 & (SD_VDD3_OC_NOW | SD_VDD3_OC_EVER) != 0
                    || e3 & (RTS5264_OVP_NOW | RTS5264_OVP_EVER) != 0;
            }
            _ => {}
        }
        if !hay {
            return None;
        }
        self.bajar_sobrecorriente();
        self.cortar_alimentacion();
        self.poner(CARD_OE, SD_OUTPUT_EN, 0);
        Some((e1, e2, e3))
    }

    // ---- luz y reposo del puente ----------------------------------------------

    /// El parpadeo automático de la luz de actividad.
    pub fn parpadeo(&mut self, si: bool) {
        match self.modelo {
            Modelo::R5209 | Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => {
                if si {
                    self.poner(CARD_AUTO_BLINK, 0xFF, 0x0D);
                } else {
                    self.poner(CARD_AUTO_BLINK, 0x08, 0x00);
                }
            }
            _ => self.poner(OLT_LED_CTL, LED_SHINE_MASK, if si { LED_SHINE_EN } else { 0 }),
        }
    }

    fn apagar_luz(&mut self) {
        match self.modelo {
            Modelo::R5209 | Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => self.poner(CARD_GPIO, 0x01, 0x01),
            Modelo::R5260 => self.poner(RTS5260_REG_GPIO_CTL0, RTS5260_REG_GPIO_MASK, RTS5260_REG_GPIO_OFF),
            _ => self.poner(GPIO_CTL, 0x02, 0x00),
        }
    }

    /// Apaga el puente antes de que el equipo se duerma.
    pub fn dormir(&mut self) {
        self.apagar_luz();
        self.r.escribir32(RTSX_BIER, 0);
        self.poner(PETXCFG, 0x08, 0x08);
        self.poner(HOST_SLEEP_STATE, 0x03, HOST_ENTER_S3);
        let m = self.modelo;
        match m {
            Modelo::R5209 | Modelo::R5286 | Modelo::R5287 | Modelo::R5289 => self.poner(FPDCTL, 0x07, 0x07),
            Modelo::R5229 => self.poner(FPDCTL, 0x03, 0x03),
            _ => {
                self.poner(AUTOLOAD_CFG_BASE + 1, 0xFF, 0);
                self.poner(AUTOLOAD_CFG_BASE + 2, 0xFF, 0);
                self.poner(AUTOLOAD_CFG_BASE + 3, RELINK_TIME_MASK, 0);
                let pm3 = self.ajustes.pm_ctrl3;
                self.poner(pm3, D3_DELINK_MODE_EN, D3_DELINK_MODE_EN);
                // Sin avisar al equipo al meter una tarjeta mientras duerme.
                match m {
                    Modelo::R522a | Modelo::R524a | Modelo::R525a => {
                        // Los tres comparten la posición de estos registros.
                        self.poner(RTS524A_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, 0);
                        self.poner(pm3, 0x01, 0x00);
                        self.poner(RTS524A_PME_FORCE_CTL, 0x30, 0x20);
                    }
                    Modelo::R5261 | Modelo::R5228 | Modelo::R5264 => {
                        self.poner(RTS5261_AUTOLOAD_CFG1, CD_RESUME_EN_MASK, 0);
                        self.poner(pm3, 0x01, 0x00);
                        self.poner(RTS5261_REG_PME_FORCE_CTL, FORCE_PM_CONTROL | FORCE_PM_VALUE, FORCE_PM_CONTROL);
                    }
                    _ => {}
                }
                match m {
                    Modelo::R5261 | Modelo::R5264 => self.poner(RTS5261_REG_FPDCTL, SSC_POWER_DOWN, SSC_POWER_DOWN),
                    Modelo::R5228 => self.poner(FPDCTL, SSC_POWER_DOWN, SSC_POWER_DOWN),
                    _ => self.poner(FPDCTL, ALL_POWER_DOWN, ALL_POWER_DOWN),
                }
            }
        }
    }

    /// Al volver del sueño.
    pub fn despertar(&mut self) {
        self.poner(HOST_SLEEP_STATE, 0x03, 0x00);
        self.arrancar();
    }
}
