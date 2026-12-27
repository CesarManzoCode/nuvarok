//! El PHY interno de los 57710, 57711 y 57712: un XGXS de cuatro carriles
//! (10 Gbit/s, o 1 y 2,5) y un SerDes de 1 Gbit/s, con los mismos registros.

use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::enlace::Enlace;
use crate::macs::base_emac;
use crate::phy::{Phy, flujo};
use crate::regs as r;

const REINICIO_XGXS: u32 = r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_XGXS0_RSTB_HW
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_XGXS0_IDDQ
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_XGXS0_PWRDWN
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_XGXS0_PWRDWN_SD
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_XGXS0_TXD_FIFO_RSTB;
const REINICIO_SERDES: u32 = r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_SERDES0_RSTB_HW
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_SERDES0_IDDQ
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_SERDES0_PWRDWN
    | r::MISC_REGISTERS_RESET_REG_3_MISC_NIG_MUX_SERDES0_PWRDWN_SD;
/// Acabó la negociación de la cláusula 73 (placa) o de la 37 (fibra).
const NEGOCIADO: u32 = r::MDIO_GP_STATUS_TOP_AN_STATUS1_CL73_AUTONEG_COMPLETE
    | r::MDIO_GP_STATUS_TOP_AN_STATUS1_CL37_AUTONEG_COMPLETE;

const IEEE0: u32 = r::MDIO_REG_BANK_COMBO_IEEE0;
const DIGITAL: u32 = r::MDIO_REG_BANK_SERDES_DIGITAL;
const BLOQUE2: u32 = r::MDIO_REG_BANK_XGXS_BLOCK2;
const PARALELA: u32 = r::MDIO_REG_BANK_10G_PARALLEL_DETECT;
const CL73_0: u32 = r::MDIO_REG_BANK_CL73_IEEEB0;
const CL73_1: u32 = r::MDIO_REG_BANK_CL73_IEEEB1;
const CL73_U: u32 = r::MDIO_REG_BANK_CL73_USERB0;

fn cambiar(c: &Chip, phy: &Phy, banco: u32, registro: u32, quitar: u32, poner: u32) {
    let v = phy.leer_banco(c, banco, registro);
    phy.escribir_banco(c, banco, registro, v & !quitar | poner);
}

impl Enlace {
    /// Saca del reinicio el SerDes que use la placa.
    pub fn despertar_serdes(&self, c: &Chip) {
        let p = self.sitio.puerto;
        let (bits, xgxs) = if self.conmutador_10g() { (REINICIO_XGXS, true) } else { (REINICIO_SERDES, false) };
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_3_CLEAR, bits << (p * 16));
        espera::pausa_us(500);
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_3_SET, bits << (p * 16));
        if xgxs {
            self.elegir_dispositivo(c);
            return;
        }
        // El SerDes obedece al bus MDIO de la cláusula 45 tras estas dos órdenes.
        let orden = base_emac(p) + r::EMAC_REG_EMAC_MDIO_COMM;
        c.escribir(r::NIG_REG_SERDES0_CTRL_MD_ST + p * 0x10, 1);
        c.escribir(orden, 0x245f_8000);
        espera::pausa_us(500);
        c.escribir(orden, 0x245d_000f);
        espera::pausa_us(500);
        c.escribir(r::NIG_REG_SERDES0_CTRL_MD_ST + p * 0x10, 0);
        c.escribir(r::NIG_REG_SERDES0_CTRL_MD_DEVAD + p * 0x10, r::DEFAULT_PHY_DEV_ADDR);
    }

    /// Con qué dispositivo MDIO contesta el XGXS.
    fn elegir_dispositivo(&self, c: &Chip) {
        let p = self.sitio.puerto;
        c.escribir(r::NIG_REG_XGXS0_CTRL_MD_ST + p * 0x18, 0);
        c.escribir(r::NIG_REG_XGXS0_CTRL_MD_DEVAD + p * 0x18, self.phys[0].dispositivo);
    }

    fn carriles_xgxs(&self, c: &Chip, phy: &Phy) {
        cambiar(c, phy, BLOQUE2, r::MDIO_XGXS_BLOCK2_TEST_MODE_LANE, 0, self.carril_maestro());
    }

    /// Reinicia el PHY y ordena sus carriles como están en la placa.
    pub fn preparar_xgxs(&mut self, c: &Chip) -> Result<(), Fallo> {
        let phy = self.phys[0];
        self.v.xgxs = true;
        let lento = phy.pedido.velocidad == 100 || phy.pedido.velocidad == 10;
        let solo_lento = phy.pedido.velocidad == 0
            && (r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_FULL..r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G)
                .contains(&phy.pedido.capacidades);
        self.v.sgmii = lento || solo_lento;
        self.v.anuncio = self.anuncio_ieee(&phy);
        self.elegir_carril(c, &phy);
        self.carriles_xgxs(c, &phy);

        cambiar(c, &phy, IEEE0, r::MDIO_COMBO_IEEE0_MII_CONTROL, 0, r::MDIO_COMBO_IEEO_MII_CONTROL_RESET);
        espera::exigir("reiniciar el SerDes del chip", 500_000, || {
            let v = phy.leer_banco(c, IEEE0, r::MDIO_COMBO_IEEE0_MII_CONTROL);
            v & r::MDIO_COMBO_IEEO_MII_CONTROL_RESET == 0
        })?;
        self.elegir_carril(c, &phy);
        self.carriles_xgxs(c, &phy);

        let rx = (self.carriles & r::PORT_HW_CFG_LANE_SWAP_CFG_RX_MASK) >> r::PORT_HW_CFG_LANE_SWAP_CFG_RX_SHIFT;
        let tx = (self.carriles & r::PORT_HW_CFG_LANE_SWAP_CFG_TX_MASK) >> r::PORT_HW_CFG_LANE_SWAP_CFG_TX_SHIFT;
        // 0x1b es cada carril en su sitio.
        let rx = if rx == 0x1b {
            0
        } else {
            rx | r::MDIO_XGXS_BLOCK2_RX_LN_SWAP_ENABLE | r::MDIO_XGXS_BLOCK2_RX_LN_SWAP_FORCE_ENABLE
        };
        let tx = if tx == 0x1b { 0 } else { tx | r::MDIO_XGXS_BLOCK2_TX_LN_SWAP_ENABLE };
        phy.escribir_banco(c, BLOQUE2, r::MDIO_XGXS_BLOCK2_RX_LN_SWAP, rx);
        phy.escribir_banco(c, BLOQUE2, r::MDIO_XGXS_BLOCK2_TX_LN_SWAP, tx);
        Ok(())
    }

    /// Detecta a quien no negocia y va fijo a 1 o a 10 Gbit/s.
    pub fn deteccion_paralela(&self, c: &Chip) {
        let phy = self.phys[0];
        let bit = r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL2_PRL_DT_EN;
        let poner = if phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G) { bit } else { 0 };
        cambiar(c, &phy, DIGITAL, r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL2, bit, poner);
        if !phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G) {
            return;
        }
        phy.escribir_banco(
            c,
            PARALELA,
            r::MDIO_10G_PARALLEL_DETECT_PAR_DET_10G_LINK,
            r::MDIO_10G_PARALLEL_DETECT_PAR_DET_10G_LINK_CNT,
        );
        cambiar(
            c,
            &phy,
            PARALELA,
            r::MDIO_10G_PARALLEL_DETECT_PAR_DET_10G_CONTROL,
            0,
            r::MDIO_10G_PARALLEL_DETECT_PAR_DET_10G_CONTROL_PARDET10G_EN,
        );
        phy.escribir_banco(
            c,
            BLOQUE2,
            r::MDIO_XGXS_BLOCK2_UNICORE_MODE_10G,
            r::MDIO_XGXS_BLOCK2_UNICORE_MODE_10G_CX4_XGXS | r::MDIO_XGXS_BLOCK2_UNICORE_MODE_10G_HIGIG_XGXS,
        );
    }

    /// Lo pone a la velocidad pedida, o a negociar.
    pub fn iniciar_xgxs(&mut self, c: &Chip) {
        let phy = self.phys[0];
        if self.v.sgmii {
            self.iniciar_sgmii(c, &phy);
            return;
        }
        if self.directo() && self.previos_propios {
            let paso = r::MDIO_REG_BANK_RX1 - r::MDIO_REG_BANK_RX0;
            for (i, v) in phy.previo_rx.iter().enumerate() {
                phy.escribir_banco(c, r::MDIO_REG_BANK_RX0 + paso * i as u32, r::MDIO_RX0_RX_EQ_BOOST, *v);
            }
            let paso = r::MDIO_REG_BANK_TX1 - r::MDIO_REG_BANK_TX0;
            for (i, v) in phy.previo_tx.iter().enumerate() {
                phy.escribir_banco(c, r::MDIO_REG_BANK_TX0 + paso * i as u32, r::MDIO_TX0_TX_DRIVER, *v);
            }
        }
        if self.v.velocidad != 0 {
            self.negociacion_xgxs(c, &phy, false);
            self.velocidad_fija(c, &phy);
            return;
        }
        // Las de más de 1 Gbit/s van en una página propia de Broadcom.
        let mut mas = 0;
        if phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_2_5G) {
            mas |= r::MDIO_OVER_1G_UP1_2_5G;
        }
        if phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G) {
            mas |= r::MDIO_OVER_1G_UP1_10G;
        }
        phy.escribir_banco(c, r::MDIO_REG_BANK_OVER_1G, r::MDIO_OVER_1G_UP1, mas);
        phy.escribir_banco(c, r::MDIO_REG_BANK_OVER_1G, r::MDIO_OVER_1G_UP3, 0x400);
        // La pausa, en las dos cláusulas.
        phy.escribir_banco(c, IEEE0, r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV, self.v.anuncio);
        cambiar(
            c,
            &phy,
            CL73_1,
            r::MDIO_CL73_IEEEB1_AN_ADV1,
            r::MDIO_CL73_IEEEB1_AN_ADV1_PAUSE_BOTH,
            self.v.anuncio << 3 & r::MDIO_CL73_IEEEB1_AN_ADV1_PAUSE_MASK,
        );
        let placa = self.directo();
        self.negociacion_xgxs(c, &phy, placa);
        self.renegociar_xgxs(c, &phy, placa);
    }

    fn negociacion_xgxs(&self, c: &Chip, phy: &Phy, placa: bool) {
        let negociar = self.v.velocidad == 0;
        let cual = |bits: u32| if negociar { bits } else { 0 };
        let an = r::MDIO_COMBO_IEEO_MII_CONTROL_AN_EN;
        let quitar = if negociar { 0 } else { an | r::MDIO_COMBO_IEEO_MII_CONTROL_RESTART_AN };
        cambiar(c, phy, IEEE0, r::MDIO_COMBO_IEEE0_MII_CONTROL, quitar, cual(an));

        let auto = r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_AUTODET;
        cambiar(
            c,
            phy,
            DIGITAL,
            r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1,
            r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_SIGNAL_DETECT_EN
                | r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_INVERT_SIGNAL_DETECT
                | auto,
            r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_FIBER_MODE | cual(auto),
        );
        let bam = r::MDIO_BAM_NEXT_PAGE_MP5_NEXT_PAGE_CTRL_BAM_MODE
            | r::MDIO_BAM_NEXT_PAGE_MP5_NEXT_PAGE_CTRL_TETON_AN;
        cambiar(
            c,
            phy,
            r::MDIO_REG_BANK_BAM_NEXT_PAGE,
            r::MDIO_BAM_NEXT_PAGE_MP5_NEXT_PAGE_CTRL,
            bam,
            cual(bam),
        );
        if !placa {
            phy.escribir_banco(c, CL73_0, r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL, 0);
            return;
        }
        phy.escribir_banco(c, CL73_U, r::MDIO_CL73_USERB0_CL73_UCTRL, 0xe);
        phy.escribir_banco(
            c,
            CL73_U,
            r::MDIO_CL73_USERB0_CL73_BAM_CTRL1,
            r::MDIO_CL73_USERB0_CL73_BAM_CTRL1_BAM_EN
                | r::MDIO_CL73_USERB0_CL73_BAM_CTRL1_BAM_STATION_MNGR_EN
                | r::MDIO_CL73_USERB0_CL73_BAM_CTRL1_BAM_NP_AFTER_BP_EN,
        );
        // Se parte de cero en las dos velocidades: si no, una vez anunciadas
        // no se dejarían de anunciar.
        let g10 = r::MDIO_CL73_IEEEB1_AN_ADV2_ADVR_10G_KX4;
        let g1 = r::MDIO_CL73_IEEEB1_AN_ADV2_ADVR_1000M_KX;
        let mut anuncio = 0;
        if phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G) {
            anuncio |= g10;
        }
        if phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G) {
            anuncio |= g1;
        }
        cambiar(c, phy, CL73_1, r::MDIO_CL73_IEEEB1_AN_ADV2, g10 | g1, anuncio);
        phy.escribir_banco(
            c,
            CL73_0,
            r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL,
            r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL_AN_EN,
        );
    }

    fn renegociar_xgxs(&self, c: &Chip, phy: &Phy, placa: bool) {
        if placa {
            let bits = r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL_AN_EN | r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL_RESTART_AN;
            cambiar(c, phy, CL73_0, r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL, 0, bits);
        } else {
            let bits = r::MDIO_COMBO_IEEO_MII_CONTROL_AN_EN | r::MDIO_COMBO_IEEO_MII_CONTROL_RESTART_AN;
            cambiar(c, phy, IEEE0, r::MDIO_COMBO_IEEE0_MII_CONTROL, 0, bits);
        }
    }

    /// Lo deja fijo a la velocidad que tenga anotada el enlace.
    pub fn fijar_xgxs(&self, c: &Chip) {
        if !c.e3() {
            let phy = self.phys[0];
            self.negociacion_xgxs(c, &phy, false);
            self.velocidad_fija(c, &phy);
        }
    }

    fn velocidad_fija(&self, c: &Chip, phy: &Phy) {
        let completo = r::MDIO_COMBO_IEEO_MII_CONTROL_FULL_DUPLEX;
        cambiar(
            c,
            phy,
            IEEE0,
            r::MDIO_COMBO_IEEE0_MII_CONTROL,
            completo | r::MDIO_COMBO_IEEO_MII_CONTROL_AN_EN | r::MDIO_COMBO_IEEO_MII_CONTROL_MAN_SGMII_SP_MASK,
            if phy.pedido.completo { completo } else { 0 },
        );
        let mut poner = 0;
        if !matches!(self.v.velocidad, 1000 | 100 | 10) {
            poner |= r::MDIO_SERDES_DIGITAL_MISC1_REFCLK_SEL_156_25M | r::MDIO_SERDES_DIGITAL_MISC1_FORCE_SPEED_SEL;
            if self.v.velocidad == 10_000 {
                poner |= r::MDIO_SERDES_DIGITAL_MISC1_FORCE_SPEED_10G_CX4;
            }
        }
        cambiar(
            c,
            phy,
            DIGITAL,
            r::MDIO_SERDES_DIGITAL_MISC1,
            r::MDIO_SERDES_DIGITAL_MISC1_FORCE_SPEED_MASK | r::MDIO_SERDES_DIGITAL_MISC1_FORCE_SPEED_SEL,
            poner,
        );
    }

    /// SGMII: 10, 100 y 1000 Mbit/s contra un PHY de cobre.
    fn iniciar_sgmii(&self, c: &Chip, phy: &Phy) {
        cambiar(
            c,
            phy,
            DIGITAL,
            r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1,
            r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_FIBER_MODE
                | r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_AUTODET
                | r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_MSTR_MODE,
            r::MDIO_SERDES_DIGITAL_A_1000X_CONTROL1_INVERT_SIGNAL_DETECT,
        );
        if self.v.velocidad == 0 {
            self.renegociar_xgxs(c, phy, false);
            return;
        }
        let mut poner = match self.v.velocidad {
            100 => r::MDIO_COMBO_IEEO_MII_CONTROL_MAN_SGMII_SP_100,
            1000 => r::MDIO_COMBO_IEEO_MII_CONTROL_MAN_SGMII_SP_1000,
            _ => 0,
        };
        let completo = r::MDIO_COMBO_IEEO_MII_CONTROL_FULL_DUPLEX;
        if phy.pedido.completo {
            poner |= completo;
        }
        cambiar(
            c,
            phy,
            IEEE0,
            r::MDIO_COMBO_IEEE0_MII_CONTROL,
            r::MDIO_COMBO_IEEO_MII_CONTROL_AN_EN | r::MDIO_COMBO_IEEO_MII_CONTROL_MAN_SGMII_SP_MASK | completo,
            poner,
        );
    }

    /// El otro extremo no negocia y se le reconoció por su señal.
    fn sin_negociar_el_otro(&self, c: &Chip, phy: &Phy) -> bool {
        if phy.pedido.velocidad != 0 {
            return false;
        }
        phy.leer_banco(c, DIGITAL, r::MDIO_SERDES_DIGITAL_A_1000X_STATUS2);
        let v = phy.leer_banco(c, DIGITAL, r::MDIO_SERDES_DIGITAL_A_1000X_STATUS2);
        if v & r::MDIO_SERDES_DIGITAL_A_1000X_STATUS2_AN_DISABLED != 0 {
            return true;
        }
        let v = phy.leer_banco(c, PARALELA, r::MDIO_10G_PARALLEL_DETECT_PAR_DET_10G_STATUS);
        v & r::MDIO_10G_PARALLEL_DETECT_PAR_DET_10G_STATUS_PD_LINK != 0
    }

    fn pausa_negociada(&mut self, c: &Chip, phy: &Phy, estado: u32) {
        let cl73 = r::MDIO_GP_STATUS_TOP_AN_STATUS1_CL73_AUTONEG_COMPLETE
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_CL73_MR_LP_NP_AN_ABLE;
        let acuerdo = if estado & cl73 == cl73 {
            let mia = phy.leer_banco(c, CL73_1, r::MDIO_CL73_IEEEB1_AN_ADV1);
            let suya = phy.leer_banco(c, CL73_1, r::MDIO_CL73_IEEEB1_AN_LP_ADV1);
            (mia & r::MDIO_CL73_IEEEB1_AN_ADV1_PAUSE_MASK) >> 8
                | (suya & r::MDIO_CL73_IEEEB1_AN_LP_ADV1_PAUSE_MASK) >> 10
        } else {
            let mia = phy.leer_banco(c, IEEE0, r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV);
            let suya = phy.leer_banco(c, IEEE0, r::MDIO_COMBO_IEEE0_AUTO_NEG_LINK_PARTNER_ABILITY1);
            (mia & r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_MASK) >> 5
                | (suya & r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_MASK) >> 7
        };
        self.resolver_pausa(acuerdo);
    }

    fn flujo_xgxs(&mut self, c: &Chip, phy: &Phy, estado: u32) {
        self.v.flujo = flujo::NINGUNO;
        if phy.pedido.flujo != flujo::AUTO {
            if phy.pedido.velocidad == 0 {
                self.pausa_negociada(c, phy, estado);
            }
            self.v.flujo = phy.pedido.flujo;
        } else if phy.pedido.velocidad != 0 {
            self.v.flujo = self.anuncio_flujo;
        } else if estado & NEGOCIADO != 0 && !self.v.sgmii {
            if self.sin_negociar_el_otro(c, phy) {
                self.v.flujo = self.anuncio_flujo;
            } else {
                self.pausa_negociada(c, phy, estado);
            }
        }
    }

    /// Un extremo que solo habla la cláusula 37 no contesta a la 73: si se le
    /// reconoce, se sigue con la 37.
    fn volver_a_cl37(&self, c: &Chip, phy: &Phy) {
        let senal = r::MDIO_RX0_RX_STATUS_SIGDET;
        if phy.leer_banco(c, r::MDIO_REG_BANK_RX0, r::MDIO_RX0_RX_STATUS) & senal != senal {
            phy.escribir_banco(
                c,
                CL73_0,
                r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL,
                r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL_AN_EN,
            );
            return;
        }
        let espera = r::MDIO_CL73_USERB0_CL73_USTAT1_LINK_STATUS_CHECK
            | r::MDIO_CL73_USERB0_CL73_USTAT1_AN_GOOD_CHECK_BAM37;
        if phy.leer_banco(c, CL73_U, r::MDIO_CL73_USERB0_CL73_USTAT1) & espera != espera {
            return;
        }
        let recibido = r::MDIO_REMOTE_PHY_MISC_RX_STATUS_CL37_FSM_RECEIVED_OVER1G_MSG
            | r::MDIO_REMOTE_PHY_MISC_RX_STATUS_CL37_FSM_RECEIVED_BRCM_OUI_MSG;
        let v = phy.leer_banco(c, r::MDIO_REG_BANK_REMOTE_PHY, r::MDIO_REMOTE_PHY_MISC_RX_STATUS);
        if v & recibido != recibido {
            return;
        }
        phy.escribir_banco(c, CL73_0, r::MDIO_CL73_IEEEB0_CL73_AN_CONTROL, 0);
        self.renegociar_xgxs(c, phy, false);
    }

    /// Lee cómo quedó el enlace del PHY interno.
    pub fn estado_xgxs(&mut self, c: &Chip) {
        let phy = self.phys[0];
        let estado = phy.leer_banco(c, r::MDIO_REG_BANK_GP_STATUS, r::MDIO_GP_STATUS_TOP_AN_STATUS1);
        let arriba = estado & r::MDIO_GP_STATUS_TOP_AN_STATUS1_LINK_STATUS != 0;
        let completo = estado & r::MDIO_GP_STATUS_TOP_AN_STATUS1_DUPLEX_STATUS != 0;
        let clase = estado & r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_MASK;
        if !self.anotar_velocidad(&phy, arriba, clase, completo) || !self.directo() {
            return;
        }
        if !arriba {
            if phy.pedido.velocidad == 0 {
                self.volver_a_cl37(c, &phy);
            }
            return;
        }
        self.v.completo = completo;
        self.flujo_xgxs(c, &phy, estado);
        if phy.pedido.velocidad != 0 {
            return;
        }
        if self.sin_negociar_el_otro(c, &phy) {
            self.v.estado |= r::LINK_STATUS_PARALLEL_DETECTION_USED;
        }
        if estado & NEGOCIADO != 0 {
            self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE;
            let placa = phy.leer_banco(c, CL73_1, r::MDIO_CL73_IEEEB1_AN_LP_ADV2);
            let mas = phy.leer_banco(c, r::MDIO_REG_BANK_OVER_1G, r::MDIO_OVER_1G_LP_UP1);
            self.anotar_otro_extremo(placa, mas);
        }
    }

    /// Ajusta la fuerza de envío a 1 Gbit/s a lo que pidió el otro extremo.
    pub fn fuerza_1g(&self, c: &Chip) {
        let phy = self.phys[0];
        let pedida = phy.leer_banco(c, r::MDIO_REG_BANK_OVER_1G, r::MDIO_OVER_1G_LP_UP2);
        let pedida = (pedida & r::MDIO_OVER_1G_LP_UP2_PREEMPHASIS_MASK) >> r::MDIO_OVER_1G_LP_UP2_PREEMPHASIS_SHIFT
            << r::MDIO_TX0_TX_DRIVER_PREEMPHASIS_SHIFT;
        if pedida == 0 {
            return;
        }
        let paso = r::MDIO_REG_BANK_TX1 - r::MDIO_REG_BANK_TX0;
        for i in 0..4 {
            let banco = r::MDIO_REG_BANK_TX0 + paso * i;
            cambiar(c, &phy, banco, r::MDIO_TX0_TX_DRIVER, r::MDIO_TX0_TX_DRIVER_PREEMPHASIS_MASK, pedida);
        }
    }

    pub fn apagar_xgxs(&self, c: &Chip) {
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_3_CLEAR, 0x1ff << (self.sitio.puerto * 16));
    }

    /// Elige el carril al que van los accesos MDIO siguientes.
    pub fn elegir_carril(&self, c: &Chip, phy: &Phy) {
        let valor = if c.e3() {
            self.valor_carril(c, phy)
        } else {
            let base = if c.generacion == Generacion::E2 { 0x37ff } else { 0x3800 };
            base + phy.direccion + self.carril_maestro()
        };
        phy.escribir_banco(c, r::MDIO_REG_BANK_AER_BLOCK, r::MDIO_AER_BLOCK_AER_REG, valor);
    }
}
