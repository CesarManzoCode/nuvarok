//! Lo propio de cada modelo: qué sabe hacer, encendido, reinicio y PHY.

use controlador::familias::red::Negociar;
use controlador::pci::{Capacidades as Pci, Registros};
use controlador::{Fallo, espera};
use ethernet_comun::mii::{self, Mdio};

use crate::regs::*;

#[derive(Clone, Copy)]
pub struct Modelo {
    pub id: u8,
    pub rev: u8,
    pub fibra: bool,
    pub tipo_medio: u8,
    pub memoria_kib: usize,
}

impl Modelo {
    pub fn leer(r: &Registros) -> Result<Modelo, Fallo> {
        let id = r.leer8(B2_CHIP_ID);
        let rev = r.leer8(B2_MAC_CFG) >> 4;
        match id {
            YUKON_EC if rev == 0 => return Err(Fallo::no_soportado("la revisión A1 del Yukon EC")),
            YUKON_XL..=YUKON_UL_2 | YUKON_OPT..=YUKON_OP_2 => {}
            _ => return Err(Fallo::no_soportado(&alloc::format!("el chip Yukon-2 {:#x}", id))),
        }
        let tipo_medio = r.leer8(B2_PMD_TYP);
        Ok(Modelo {
            id,
            rev,
            fibra: matches!(tipo_medio, b'L' | b'S' | b'P'),
            tipo_medio,
            memoria_kib: usize::from(r.leer8(B2_E_0)) * 4,
        })
    }

    pub fn nombre(&self) -> &'static str {
        match self.id {
            YUKON_XL => "Marvell Yukon-2 XL",
            YUKON_EC_U => "Marvell Yukon-2 EC Ultra",
            YUKON_EX => "Marvell Yukon-2 Extreme",
            YUKON_EC => "Marvell Yukon-2 EC",
            YUKON_FE => "Marvell Yukon-2 FE",
            YUKON_FE_P => "Marvell Yukon-2 FE+",
            YUKON_SUPR => "Marvell Yukon-2 Supreme",
            YUKON_UL_2 => "Marvell Yukon-2 Ultra 2",
            YUKON_OPT => "Marvell Yukon-2 Optima",
            YUKON_PRM => "Marvell Yukon-2 Optima Prime",
            _ => "Marvell Yukon-2 Optima 2",
        }
    }

    pub fn gigabit(&self) -> bool {
        !matches!(self.id, YUKON_FE | YUKON_FE_P)
    }

    fn phy_nuevo(&self) -> bool {
        matches!(self.id, YUKON_XL | YUKON_EC_U | YUKON_EX | YUKON_FE_P | YUKON_SUPR)
    }

    /// Los que separan el tamaño de segmento y marcan las sumas de recepción.
    pub fn le_nuevos(&self) -> bool {
        matches!(self.id, YUKON_EX | YUKON_FE_P | YUKON_SUPR | YUKON_OPT | YUKON_PRM | YUKON_OP_2)
    }

    pub fn suma_automatica(&self) -> bool {
        matches!(self.id, YUKON_FE_P | YUKON_SUPR) || self.id == YUKON_EX && self.rev != 2
    }

    fn ahorro_avanzado(&self) -> bool {
        !matches!(self.id, YUKON_XL | YUKON_EC | YUKON_FE)
    }

    pub fn fe_p_a0(&self) -> bool {
        self.id == YUKON_FE_P && self.rev == 0
    }

    pub fn mhz(&self) -> u32 {
        match self.id {
            YUKON_FE => 100,
            YUKON_FE_P => 50,
            YUKON_XL => 156,
            _ => 125,
        }
    }
}

pub struct Phy<'a>(pub &'a Registros);

impl Mdio for Phy<'_> {
    fn leer(&mut self, registro: u8) -> Result<u16, Fallo> {
        let r = self.0;
        r.escribir16(GMAC + GM_SMI_CTRL, u16::from(registro & 0x1f) << 6 | SMI_LEER);
        espera::exigir("leer un registro del PHY", 2_000, || r.leer16(GMAC + GM_SMI_CTRL) & SMI_LEIDO != 0)?;
        Ok(r.leer16(GMAC + GM_SMI_DATA))
    }

    fn escribir(&mut self, registro: u8, valor: u16) -> Result<(), Fallo> {
        let r = self.0;
        r.escribir16(GMAC + GM_SMI_DATA, valor);
        r.escribir16(GMAC + GM_SMI_CTRL, u16::from(registro & 0x1f) << 6);
        espera::exigir("escribir un registro del PHY", 2_000, || r.leer16(GMAC + GM_SMI_CTRL) & SMI_OCUPADO == 0)
    }
}

/// Alimentación principal, relojes y, donde lo hay, el ahorro avanzado apagado.
pub fn encender(r: &Registros, pci: &Pci, m: &Modelo) -> Result<(), Fallo> {
    r.escribir8(B0_POWER_CTRL, PC_ENCENDIDO);
    r.escribir32(B2_Y2_CLK_CTRL, Y2_CLK_DIV_DIS);
    r.escribir8(B2_Y2_CLK_GATE, if m.id == YUKON_XL && m.rev > 1 { CLK_GATE_DIS } else { 0 });
    if m.ahorro_avanzado() {
        pci.escribir32(PCI_DEV_REG3, 0)?;
        let v = pci.leer32(PCI_DEV_REG4)?;
        pci.escribir32(PCI_DEV_REG4, v & P_ASPM_CONTROL_MSK)?;
        let v = pci.leer32(PCI_DEV_REG5)?;
        pci.escribir32(PCI_DEV_REG5, v & P_CTL_TIM_VMAIN_AV_MSK)?;
        pci.escribir32(PCI_CFG_REG_1, 0)?;
        r.escribir16(B0_CTST, Y2_HW_WOL_ON);
        r.cambiar32(B2_GP_IO, 0, GLB_GPIO_STAT_RACE_DIS);
        r.asentar(B2_GP_IO);
    }
    r.escribir16(B0_CTST, Y2_LED_STAT_ON);
    Ok(())
}

/// Alimentación auxiliar antes de dormir.
pub fn alimentacion_auxiliar(r: &Registros, m: &Modelo) {
    r.escribir8(B2_Y2_CLK_GATE, if m.id == YUKON_XL && m.rev > 1 { 0 } else { CLK_GATE_DIS });
    r.escribir8(B0_POWER_CTRL, PC_AUXILIAR);
    r.escribir16(B0_CTST, Y2_LED_STAT_OFF);
}

/// Reinicio entero del chip. Devuelve la máscara de errores de hardware.
pub fn reiniciar(r: &Registros, pci: &Pci, m: &Modelo, pcie: bool) -> Result<u32, Fallo> {
    pci.escribir32(PCI_DEV_REG3, 0)?;
    r.escribir8(B0_CTST, CS_RST_CLR);
    // Para el procesador de gestión.
    if matches!(m.id, YUKON_EX | YUKON_SUPR) {
        r.escribir32(CPU_WDOG, 0);
        r.cambiar16(HCU_CCSR, HCU_CCSR_LIMPIAR, 0);
        r.escribir32(CPU_WDOG, 0);
    } else {
        r.escribir8(HCU_CCSR, Y2_ASF_RESET);
    }
    r.escribir16(B0_CTST, Y2_ASF_DISABLE);
    r.escribir8(B0_CTST, CS_RST_SET);
    r.escribir8(B0_CTST, CS_RST_CLR);
    r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_ON);
    let estado = pci.leer16(6)?;
    pci.escribir16(6, estado)?;
    r.escribir8(B0_CTST, CS_MRST_CLR);
    let mut errores = Y2_HWE_MASCARA;
    if pcie {
        r.escribir32(Y2_CFG_AER_UNCOR, u32::MAX);
        if r.leer32(B0_HWE_ISRC) & Y2_IS_PCI_EXP == 0 {
            errores |= Y2_IS_PCI_EXP;
        }
    }
    encender(r, pci, m)?;
    r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_OFF);
    r.escribir8(GMAC_LINK_CTRL, GMLC_RST_SET);
    r.escribir8(GMAC_LINK_CTRL, GMLC_RST_CLR);
    if matches!(m.id, YUKON_EX | YUKON_SUPR) {
        r.escribir16(GMAC_CTRL, GMC_BYP);
    }
    if m.id == YUKON_SUPR && m.rev > 1 {
        pci.escribir32(PCI_DEV_REG3, P_CLK_MACSEC_DIS)?;
    }
    r.escribir32(B2_I2C_IRQ, 1);
    r.escribir8(B2_TI_CTRL, TIM_STOP);
    r.escribir8(B2_TI_CTRL, TIM_CLR_IRQ);
    r.escribir32(B28_DPT_CTRL, DPT_STOP);
    r.escribir8(GMAC_TI_ST_CTRL, GMT_ST_STOP);
    r.escribir8(GMAC_TI_ST_CTRL, GMT_ST_CLR_IRQ);
    r.escribir8(TXA_CTRL, TXA_ENA_ARB);
    r.escribir8(B3_RI_CTRL, RI_RST_CLR);
    for i in 0..12 {
        r.escribir8(B3_RI_PLAZOS + i, RI_PLAZO);
    }
    r.escribir32(B0_HWE_IMSK, errores);
    Ok(errores)
}

pub fn encender_phy(r: &Registros, pci: &Pci, m: &Modelo) -> Result<(), Fallo> {
    r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_ON);
    let mut v = pci.leer32(PCI_DEV_REG1)? & !PCI_Y2_PHY1_POWD;
    if m.id == YUKON_XL && m.rev > 1 {
        v |= PCI_Y2_PHY1_COMA;
    }
    pci.escribir32(PCI_DEV_REG1, v)?;
    r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_OFF);
    pci.leer32(PCI_DEV_REG1)?;
    if m.id == YUKON_FE {
        Phy(r).escribir(mii::BMCR, PHY_CT_ANE)?;
    } else if m.ahorro_avanzado() {
        r.escribir8(GPHY_CTRL, GPC_RST_CLR);
    }
    Ok(())
}

pub fn apagar_phy(r: &Registros, pci: &Pci, m: &Modelo) -> Result<(), Fallo> {
    r.escribir8(GPHY_CTRL, GPC_RST_CLR);
    r.escribir8(GMAC_CTRL, GMC_RST_CLR);
    let mut phy = Phy(r);
    if m.phy_nuevo() {
        phy.escribir(PHY_EXT_ADR, 2)?;
        let v = phy.leer(PHY_PHY_CTRL)?;
        phy.escribir(PHY_PHY_CTRL, v & !PHY_MAC_GMIF_PUP)?;
        phy.escribir(PHY_EXT_ADR, 0)?;
    }
    let gp = GM_GPCR_FL_PASS | GM_GPCR_SPEED_100 | GM_GPCR_AU_DUP_DIS | GM_GPCR_AU_FCT_DIS | GM_GPCR_AU_SPD_DIS;
    r.escribir16(GMAC + GM_GP_CTRL, gp);
    if m.id != YUKON_EC {
        if m.id == YUKON_EC_U {
            phy.escribir(PHY_EXT_ADR, 2)?;
            let v = phy.leer(PHY_PHY_CTRL)?;
            phy.escribir(PHY_PHY_CTRL, v | PHY_PC_POW_D_ENA)?;
            phy.escribir(PHY_EXT_ADR, 0)?;
        }
        phy.escribir(mii::BMCR, PHY_CT_PDOWN)?;
    }
    r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_ON);
    let v = pci.leer32(PCI_DEV_REG1)?;
    pci.escribir32(PCI_DEV_REG1, v | PCI_Y2_PHY1_POWD)?;
    r.escribir8(B2_TST_CTRL1, TST_CFG_WRITE_OFF);
    Ok(())
}

/// Ajustes del PHY y lo que se anuncia o se fuerza. `sin_gigabit` para dormir.
pub fn iniciar_phy(r: &Registros, m: &Modelo, como: Negociar, sin_gigabit: bool) -> Result<(), Fallo> {
    let mut phy = Phy(r);
    let auto = !matches!(como, Negociar::Fijo(..));
    if auto && !m.phy_nuevo() {
        let v = phy.leer(PHY_EXT_CTRL)? & !PHY_EC_MASCARA;
        let dsc = if m.id == YUKON_EC { PHY_EC_DSC_EC } else { PHY_EC_DSC_OTROS };
        phy.escribir(PHY_EXT_CTRL, v | PHY_EC_MAC_25 | dsc)?;
    }
    let mut ctrl = phy.leer(PHY_PHY_CTRL)?;
    if m.fibra {
        ctrl &= !PHY_PC_MDIX_MSK;
    } else if !m.gigabit() {
        ctrl |= PHY_PC_MDIX_AUTO >> 1;
        if m.fe_p_a0() {
            let v = phy.leer(PHY_FE_SPEC_2)?;
            phy.escribir(PHY_FE_SPEC_2, v | PHY_FESC_SEL_CL_A)?;
        }
    } else {
        ctrl = ctrl & !PHY_PC_EN_DET_MSK | PHY_PC_MDIX_AUTO;
        if auto && m.phy_nuevo() {
            ctrl = ctrl & !PHY_PC_DSC_MSK | PHY_PC_DSC_VALOR;
        }
    }
    phy.escribir(PHY_PHY_CTRL, ctrl)?;

    if m.id == YUKON_XL && m.fibra {
        let pagina = phy.leer(PHY_EXT_ADR)?;
        phy.escribir(PHY_EXT_ADR, 2)?;
        let v = phy.leer(PHY_PHY_CTRL)?;
        phy.escribir(PHY_PHY_CTRL, v & !PHY_MAC_MD_MSK | PHY_MAC_MD_1000BX)?;
        if m.tipo_medio == b'P' {
            phy.escribir(PHY_EXT_ADR, 1)?;
            let v = phy.leer(PHY_PHY_CTRL)?;
            phy.escribir(PHY_PHY_CTRL, v | PHY_FIB_SIGD_POL)?;
        }
        phy.escribir(PHY_EXT_ADR, pagina)?;
    }

    // Con velocidad fija el MAC no la toma del PHY.
    let mut general = 0;
    if let Negociar::Fijo(v, completo) = como {
        general = GM_GPCR_AU_DUP_DIS | GM_GPCR_AU_SPD_DIS;
        general |= match v {
            controlador::familias::red::velocidades::G1 => GM_GPCR_SPEED_1000,
            controlador::familias::red::velocidades::M100 => GM_GPCR_SPEED_100,
            _ => 0,
        };
        if completo {
            general |= GM_GPCR_DUP_FULL;
        }
    }
    r.escribir16(GMAC + GM_GP_CTRL, general);

    if m.fibra {
        phy.escribir(mii::ANAR, 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8)?;
        phy.escribir(mii::BMCR, PHY_CT_RESET | PHY_CT_ANE | PHY_CT_RE_CFG | PHY_CT_DUP_MD)?;
    } else {
        let como = if sin_gigabit {
            use controlador::familias::red::velocidades::{M10, M100};
            Negociar::Solo(M10 | M100)
        } else {
            como
        };
        mii::negociar(&mut phy, como, m.gigabit())?;
        let v = phy.leer(mii::BMCR)?;
        phy.escribir(mii::BMCR, v | PHY_CT_RESET)?;
    }

    // Ajustes analógicos del fabricante.
    if matches!(m.id, YUKON_EC_U | YUKON_UL_2) {
        phy.escribir(PHY_EXT_ADR, 255)?;
        phy.escribir(0x18, 0xaa99)?;
        phy.escribir(0x17, 0x2011)?;
        if m.id == YUKON_EC_U {
            phy.escribir(0x18, 0xa204)?;
            phy.escribir(0x17, 0x2002)?;
        }
        phy.escribir(PHY_EXT_ADR, 0)?;
    } else if m.fe_p_a0() {
        phy.escribir(PHY_PAGE_ADDR, 17)?;
        phy.escribir(PHY_PAGE_DATA, 0x3f60)?;
    } else if m.id == YUKON_OPT && m.rev == 0 {
        phy.escribir(PHY_EXT_ADR, 0x00ff)?;
        phy.escribir(24, 0x2800)?;
        phy.escribir(23, 0x2001)?;
        phy.escribir(PHY_EXT_ADR, 0)?;
    } else if m.id == YUKON_PRM && r.leer8(B2_MAC_CFG) & 0xf == 7 {
        phy.escribir(PHY_EXT_ADR, 0x00fb)?;
        for (reg, v) in [(1, 0x4099), (3, 0x1120), (11, 0x113c), (14, 0x8100), (15, 0x112a), (17, 0x1008)] {
            phy.escribir(reg, v)?;
        }
        phy.escribir(PHY_EXT_ADR, 0x00fc)?;
        phy.escribir(1, 0x20b0)?;
        phy.escribir(PHY_EXT_ADR, 0x00ff)?;
        for (reg, v) in [
            (0x156u16, 0x58ceu16), (0x153, 0x99eb), (0x141, 0x8064), (0x000, 0x0000), (0x151, 0x8433),
            (0x14b, 0x8c44), (0x14c, 0x0f90), (0x14f, 0x39aa), (0x14d, 0xba33), (0x144, 0x0048),
            (0x152, 0x2010), (0x140, 0x4444), (0x154, 0x2f3b), (0x158, 0xb203), (0x157, 0x2029),
        ] {
            phy.escribir(17, v)?;
            phy.escribir(16, reg | 1 << 13)?;
        }
        phy.escribir(PHY_EXT_ADR, 0)?;
        let v = phy.leer(PHY_EXT_CTRL)?;
        phy.escribir(PHY_EXT_CTRL, v | PHY_EC_10B_TE)?;
    }
    phy.escribir(PHY_INT_MASK, if auto { PHY_IS_AN_COMPL } else { PHY_IS_NORMAL })
}
