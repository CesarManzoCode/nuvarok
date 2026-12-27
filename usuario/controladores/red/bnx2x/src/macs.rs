//! Los MAC de un puerto, uno para cada generación y velocidad: el EMAC (hasta
//! 2,5 Gbit/s) y el BMAC (10 Gbit/s) de los 5771x, y el UMAC y el XMAC (10 y
//! 20 Gbit/s) de los 578xx. Solo uno está encendido a la vez.

use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::enlace::Enlace;
use crate::phy::{flujo, rasgo, reloj_mdio, sabe};
use crate::regs as r;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mac {
    Ninguno,
    Emac,
    Bmac,
    Umac,
    Xmac,
}

/// Lo más largo que se deja pasar, con cabecera, dos etiquetas y CRC.
const TRAMA_MAXIMA: u32 = r::ETH_MAX_JUMBO_PACKET_SIZE + 14 + 8 + 8;
const REINICIOS: u32 = r::GRCBASE_MISC;

fn quitar_reinicio2(c: &Chip, bits: u32) {
    c.escribir(REINICIOS + r::MISC_REGISTERS_RESET_REG_2_SET, bits);
}

fn poner_reinicio2(c: &Chip, bits: u32) {
    c.escribir(REINICIOS + r::MISC_REGISTERS_RESET_REG_2_CLEAR, bits);
}

pub fn base_emac(puerto: u32) -> u32 {
    if puerto != 0 { r::GRCBASE_EMAC1 } else { r::GRCBASE_EMAC0 }
}

pub fn base_xmac(puerto: u32) -> u32 {
    if puerto != 0 { r::GRCBASE_XMAC1 } else { r::GRCBASE_XMAC0 }
}

pub fn base_umac(puerto: u32) -> u32 {
    if puerto != 0 { r::GRCBASE_UMAC1 } else { r::GRCBASE_UMAC0 }
}

pub fn base_bmac(puerto: u32) -> u32 {
    if puerto != 0 { r::NIG_REG_INGRESS_BMAC1_MEM } else { r::NIG_REG_INGRESS_BMAC0_MEM }
}

impl Enlace {
    fn mac_baja(&self) -> u32 {
        u32::from_be_bytes([self.mac[2], self.mac[3], self.mac[4], self.mac[5]])
    }

    fn mac_alta(&self) -> u32 {
        u32::from(self.mac[0]) << 8 | u32::from(self.mac[1])
    }

    pub fn pausa_envio(&self) -> bool {
        self.v.flujo & flujo::ENVIO != 0
    }

    pub fn pausa_recepcion(&self) -> bool {
        self.v.flujo & flujo::RECEPCION != 0
    }

    pub fn relojes_mdio(&self, c: &Chip) {
        for phy in self.presentes() {
            if phy.mdio != 0 {
                reloj_mdio(c, phy.mdio);
            }
        }
    }

    /// Reinicia el EMAC, que además lleva el bus MDIO en todos los chips.
    pub fn iniciar_emac(&self, c: &Chip) -> Result<(), Fallo> {
        let p = self.sitio.puerto;
        let base = base_emac(p);
        let bit = r::MISC_REGISTERS_RESET_REG_2_RST_EMAC0_HARD_CORE << p;
        poner_reinicio2(c, bit);
        espera::pausa_us(5);
        quitar_reinicio2(c, bit);
        c.poner(base + r::EMAC_REG_EMAC_MODE, r::EMAC_MODE_RESET);
        c.esperar(base + r::EMAC_REG_EMAC_MODE, r::EMAC_MODE_RESET, 0, 10_000).map_err(|e| e.en("reiniciar el EMAC"))?;
        self.relojes_mdio(c);
        c.escribir(base + r::EMAC_REG_EMAC_MAC_MATCH, self.mac_alta());
        c.escribir(base + r::EMAC_REG_EMAC_MAC_MATCH + 4, self.mac_baja());
        Ok(())
    }

    /// Abre el paso entre el MAC de los 578xx y el resto del chip.
    pub fn paso_nig(&self, c: &Chip, pausa: bool, abrir: bool) {
        let p = self.sitio.puerto;
        let elegir = |a: u32, b: u32| if p != 0 { b } else { a };
        c.escribir(elegir(r::NIG_REG_P0_MAC_IN_EN, r::NIG_REG_P1_MAC_IN_EN), u32::from(abrir));
        c.escribir(elegir(r::NIG_REG_P0_MAC_OUT_EN, r::NIG_REG_P1_MAC_OUT_EN), u32::from(abrir));
        c.escribir(elegir(r::NIG_REG_P0_MAC_PAUSE_OUT_EN, r::NIG_REG_P1_MAC_PAUSE_OUT_EN), u32::from(pausa));
    }

    /// Enciende o apaga el UMAC sin perder su configuración.
    pub fn mover_umac(&self, c: &Chip, encender: bool) {
        let p = self.sitio.puerto;
        if c.leer(r::MISC_REG_RESET_REG_2) & r::MISC_REGISTERS_RESET_REG_2_UMAC0 << p == 0 {
            return;
        }
        let en = base_umac(p) + r::UMAC_REG_COMMAND_CONFIG;
        let bits = r::UMAC_COMMAND_CONFIG_REG_TX_ENA | r::UMAC_COMMAND_CONFIG_REG_RX_ENA;
        if encender { c.poner(en, bits) } else { c.quitar(en, bits) }
    }

    fn encender_umac(&mut self, c: &Chip) {
        let p = self.sitio.puerto;
        let base = base_umac(p);
        let bit = r::MISC_REGISTERS_RESET_REG_2_UMAC0 << p;
        poner_reinicio2(c, bit);
        espera::pausa_ms(1);
        quitar_reinicio2(c, bit);
        c.escribir(r::NIG_REG_EGRESS_EMAC0_PORT + p * 4, 1);
        let mut v = r::UMAC_COMMAND_CONFIG_REG_PROMIS_EN
            | r::UMAC_COMMAND_CONFIG_REG_PAD_EN
            | r::UMAC_COMMAND_CONFIG_REG_SW_RESET
            | r::UMAC_COMMAND_CONFIG_REG_NO_LGTH_CHECK;
        v |= match self.v.velocidad {
            100 => 1,
            1000 => 2,
            2500 => 3,
            _ => 0,
        } << 2;
        if !self.pausa_envio() {
            v |= r::UMAC_COMMAND_CONFIG_REG_IGNORE_TX_PAUSE;
        }
        if !self.pausa_recepcion() {
            v |= r::UMAC_COMMAND_CONFIG_REG_PAUSE_IGNORE;
        }
        if !self.v.completo {
            v |= r::UMAC_COMMAND_CONFIG_REG_HD_ENA;
        }
        let orden = base + r::UMAC_REG_COMMAND_CONFIG;
        c.escribir(orden, v);
        espera::pausa_us(50);
        if self.v.ahorro & r::SHMEM_EEE_ADV_STATUS_MASK != 0 {
            c.escribir(base + r::UMAC_REG_UMAC_EEE_CTRL, r::UMAC_UMAC_EEE_CTRL_REG_EEE_EN);
            c.escribir(base + r::UMAC_REG_EEE_WAKE_TIMER, 0x11);
        } else {
            c.escribir(base + r::UMAC_REG_UMAC_EEE_CTRL, 0);
        }
        c.escribir(base + r::UMAC_REG_MAC_ADDR0, self.mac_baja());
        c.escribir(base + r::UMAC_REG_MAC_ADDR1, self.mac_alta());
        v &= !r::UMAC_COMMAND_CONFIG_REG_PAD_EN;
        v |= r::UMAC_COMMAND_CONFIG_REG_TX_ENA | r::UMAC_COMMAND_CONFIG_REG_RX_ENA;
        c.escribir(orden, v);
        espera::pausa_us(50);
        c.escribir(orden, v & !r::UMAC_COMMAND_CONFIG_REG_SW_RESET);
        c.escribir(base + r::UMAC_REG_MAXFR, 0x2710);
        self.paso_nig(c, self.pausa_envio(), true);
        self.v.mac = Mac::Umac;
    }

    fn reiniciar_xmac(&self, c: &Chip) {
        // En las placas de cuatro puertos el bloque se comparte con el otro
        // puerto del camino: si ya está en marcha no se toca.
        let compartido =
            matches!(c.id >> 16, r::CHIP_NUM_57840_4_10 | r::CHIP_NUM_57840_2_20 | r::CHIP_NUM_57840_OBSOLETE);
        if compartido
            && c.cuatro_puertos
            && c.leer(r::MISC_REG_RESET_REG_2) & r::MISC_REGISTERS_RESET_REG_2_XMAC != 0
        {
            return;
        }
        poner_reinicio2(c, r::MISC_REGISTERS_RESET_REG_2_XMAC);
        espera::pausa_ms(1);
        quitar_reinicio2(c, r::MISC_REGISTERS_RESET_REG_2_XMAC);
        c.escribir(r::MISC_REG_XMAC_CORE_PORT_MODE, u32::from(c.cuatro_puertos));
        let modo = if c.cuatro_puertos || self.v.velocidad == 10_000 { 3 } else { 1 };
        c.escribir(r::MISC_REG_XMAC_PHY_PORT_MODE, modo);
        poner_reinicio2(c, r::MISC_REGISTERS_RESET_REG_2_XMAC_SOFT);
        espera::pausa_ms(1);
        quitar_reinicio2(c, r::MISC_REGISTERS_RESET_REG_2_XMAC_SOFT);
    }

    pub fn mover_xmac(&self, c: &Chip, encender: bool) {
        if c.leer(r::MISC_REG_RESET_REG_2) & r::MISC_REGISTERS_RESET_REG_2_XMAC == 0 {
            return;
        }
        let base = base_xmac(self.sitio.puerto);
        // Suelta la pausa que hubiera quedado puesta en el otro extremo.
        let pausa = c.leer(base + r::XMAC_REG_PFC_CTRL_HI);
        c.escribir(base + r::XMAC_REG_PFC_CTRL_HI, pausa & !2);
        c.escribir(base + r::XMAC_REG_PFC_CTRL_HI, pausa | 2);
        let bits = r::XMAC_CTRL_REG_TX_EN | r::XMAC_CTRL_REG_RX_EN;
        if encender { c.poner(base + r::XMAC_REG_CTRL, bits) } else { c.quitar(base + r::XMAC_REG_CTRL, bits) }
    }

    /// Olvida las fallas de enlace que el XMAC tenía apuntadas.
    pub fn limpiar_fallas_xmac(&self, c: &Chip) {
        let en = base_xmac(self.sitio.puerto) + r::XMAC_REG_CLEAR_RX_LSS_STATUS;
        c.escribir(en, 0);
        c.escribir(
            en,
            r::XMAC_CLEAR_RX_LSS_STATUS_REG_CLEAR_LOCAL_FAULT_STATUS
                | r::XMAC_CLEAR_RX_LSS_STATUS_REG_CLEAR_REMOTE_FAULT_STATUS,
        );
    }

    fn encender_xmac(&mut self, c: &Chip) {
        let p = self.sitio.puerto;
        let base = base_xmac(p);
        let interno = self.phys[0];
        self.reiniciar_xmac(c);
        c.escribir(r::NIG_REG_EGRESS_EMAC0_PORT + p * 4, 0);
        if !interno.tiene(rasgo::VIGILAR_FALLAS) {
            c.escribir(
                base + r::XMAC_REG_RX_LSS_CTRL,
                r::XMAC_RX_LSS_CTRL_REG_LOCAL_FAULT_DISABLE | r::XMAC_RX_LSS_CTRL_REG_REMOTE_FAULT_DISABLE,
            );
            self.limpiar_fallas_xmac(c);
        }
        c.escribir(base + r::XMAC_REG_RX_MAX_SIZE, 0x2710);
        // CRC propio y relleno hasta 64 bytes.
        c.escribir(base + r::XMAC_REG_TX_CTRL, 0xc800);

        let mut pausa = 0x18000;
        if self.pausa_recepcion() {
            pausa |= r::XMAC_PAUSE_CTRL_REG_RX_PAUSE_EN;
        }
        if self.pausa_envio() {
            pausa |= r::XMAC_PAUSE_CTRL_REG_TX_PAUSE_EN;
        }
        c.escribir(base + r::XMAC_REG_PAUSE_CTRL, pausa);
        c.escribir(base + r::XMAC_REG_PFC_CTRL, 0xffff_8000);
        c.escribir(base + r::XMAC_REG_PFC_CTRL_HI, 2);
        c.escribir(base + r::XMAC_REG_CTRL_SA_LO, self.mac_baja());
        c.escribir(base + r::XMAC_REG_CTRL_SA_HI, self.mac_alta());
        espera::pausa_us(30);

        if self.v.ahorro & r::SHMEM_EEE_ADV_STATUS_MASK != 0 {
            c.escribir(base + r::XMAC_REG_EEE_TIMERS_HI, 0x138_0008);
            c.escribir(base + r::XMAC_REG_EEE_CTRL, 1);
        } else {
            c.escribir(base + r::XMAC_REG_EEE_CTRL, 0);
        }
        let mut v = r::XMAC_CTRL_REG_TX_EN | r::XMAC_CTRL_REG_RX_EN;
        if self.v.velocidad == 20_000 && interno.sabe & sabe::G20_KR2 != 0 {
            v |= r::XMAC_CTRL_REG_XLGMII_ALIGN_ENB;
        }
        c.escribir(base + r::XMAC_REG_CTRL, v);
        self.paso_nig(c, self.pausa_envio(), true);
        self.v.mac = Mac::Xmac;
    }

    fn encender_emac(&mut self, c: &Chip) {
        let p = self.sitio.puerto;
        let base = base_emac(p);
        poner_reinicio2(c, r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0 << p);
        c.escribir(r::NIG_REG_EGRESS_EMAC0_PORT + p * 4, 1);
        if self.v.xgxs {
            c.escribir(r::NIG_REG_XGXS_LANE_SEL_P0 + p * 4, self.carril_maestro());
        }
        c.escribir(r::NIG_REG_XGXS_SERDES0_MODE_SEL + p * 4, u32::from(self.v.xgxs));
        let rx = base + r::EMAC_REG_EMAC_RX_MODE;
        let tx = base + r::EMAC_REG_EMAC_TX_MODE;
        let pausa_tx = r::EMAC_TX_MODE_EXT_PAUSE_EN | r::EMAC_TX_MODE_FLOW_EN;
        c.poner(rx, r::EMAC_RX_MODE_RESET);
        c.poner(tx, r::EMAC_TX_MODE_RESET);
        c.quitar(rx, r::EMAC_RX_MODE_FLOW_EN);
        c.quitar(tx, pausa_tx);
        if self.pausa_recepcion() {
            c.poner(rx, r::EMAC_RX_MODE_FLOW_EN);
        }
        if self.pausa_envio() {
            c.poner(tx, pausa_tx);
        }
        c.escribir(base + r::EMAC_REG_RX_PFC_MODE, 0);
        // El filtro lo hace el procesador de recepción: aquí pasa todo.
        c.poner(rx, r::EMAC_RX_MODE_KEEP_VLAN_TAG | r::EMAC_RX_MODE_PROMISCUOUS);
        c.quitar(base + r::EMAC_REG_EMAC_MODE, 0x810);
        c.escribir(r::NIG_REG_NIG_EMAC0_EN + p * 4, 1);
        c.escribir(base + r::EMAC_REG_EMAC_RX_MTU_SIZE, r::EMAC_RX_MTU_SIZE_JUMBO_ENA | TRAMA_MAXIMA);
        c.escribir(r::NIG_REG_NIG_INGRESS_EMAC0_NO_CRC + p * 4, 1);
        c.escribir(r::NIG_REG_BMAC0_IN_EN + p * 4, 0);
        c.escribir(r::NIG_REG_BMAC0_PAUSE_OUT_EN + p * 4, 0);
        c.escribir(r::NIG_REG_BMAC0_OUT_EN + p * 4, 0);
        c.escribir(r::NIG_REG_EMAC0_IN_EN + p * 4, 1);
        c.escribir(r::NIG_REG_EMAC0_PAUSE_OUT_EN + p * 4, u32::from(self.pausa_envio()));
        c.escribir(r::NIG_REG_EGRESS_EMAC0_OUT_EN + p * 4, 1);
        c.escribir(r::NIG_REG_BMAC0_REGS_OUT_EN + p * 4, 0);
        self.v.mac = Mac::Emac;
    }

    /// Velocidad y dúplex del EMAC.
    fn programar_emac(&self, c: &Chip) {
        let base = base_emac(self.sitio.puerto);
        c.quitar(
            base + r::EMAC_REG_EMAC_MODE,
            r::EMAC_MODE_25G_MODE | r::EMAC_MODE_PORT_MII_10M | r::EMAC_MODE_HALF_DUPLEX,
        );
        let mut modo = match self.v.velocidad {
            10 => r::EMAC_MODE_PORT_MII_10M,
            100 => r::EMAC_MODE_PORT_MII,
            2500 => r::EMAC_MODE_25G_MODE | r::EMAC_MODE_PORT_GMII,
            _ => r::EMAC_MODE_PORT_GMII,
        };
        if !self.v.completo {
            modo |= r::EMAC_MODE_HALF_DUPLEX;
        }
        c.poner(base + r::EMAC_REG_EMAC_MODE, modo);
    }

    fn escribir_bmac(&self, c: &mut Chip, registro: u32, bajo: u32, alto: u32) -> Result<(), Fallo> {
        c.escribir64(base_bmac(self.sitio.puerto) + registro, bajo, alto)?;
        if c.generacion == Generacion::E2 {
            espera::pausa_us(30);
        }
        Ok(())
    }

    fn configurar_bmac1(&self, c: &mut Chip) -> Result<(), Fallo> {
        self.escribir_bmac(c, r::BIGMAC_REGISTER_BMAC_XGXS_CONTROL, 0x3c, 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_TX_SOURCE_ADDR, self.mac_baja(), self.mac_alta())?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_BMAC_CONTROL, 3, 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_RX_MAX_SIZE, TRAMA_MAXIMA, 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_RX_CONTROL, self.control_rx_bmac(), 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_TX_CONTROL, self.control_tx_bmac(), 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_TX_MAX_SIZE, TRAMA_MAXIMA, 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_CNT_MAX_SIZE, TRAMA_MAXIMA, 0)?;
        self.escribir_bmac(c, r::BIGMAC_REGISTER_RX_LLFC_MSG_FLDS, 0x100_0200, 0)
    }

    fn configurar_bmac2(&self, c: &mut Chip) -> Result<(), Fallo> {
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_BMAC_CONTROL, 0, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_BMAC_XGXS_CONTROL, 0x3c, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_TX_SOURCE_ADDR, self.mac_baja(), self.mac_alta())?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_RX_LLFC_MSG_FLDS, 0x100_0200, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_RX_MAX_SIZE, TRAMA_MAXIMA, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_TX_MAX_SIZE, TRAMA_MAXIMA, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_CNT_MAX_SIZE, TRAMA_MAXIMA - 2, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_RX_CONTROL, self.control_rx_bmac(), 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_TX_CONTROL, self.control_tx_bmac(), 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_PFC_CONTROL, 8, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_TX_PAUSE_CONTROL, 0x8000, 0)?;
        self.escribir_bmac(c, r::BIGMAC2_REGISTER_BMAC_CONTROL, 3, 0)
    }

    fn control_rx_bmac(&self) -> u32 {
        0x14 | if self.pausa_recepcion() { 1 << 5 } else { 0 }
    }

    fn control_tx_bmac(&self) -> u32 {
        0xc0 | if self.pausa_envio() { 0x80_0000 } else { 0 }
    }

    fn encender_bmac(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let p = self.sitio.puerto;
        let bit = r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0 << p;
        poner_reinicio2(c, bit);
        espera::pausa_ms(1);
        quitar_reinicio2(c, bit);
        c.escribir(r::NIG_REG_BMAC0_REGS_OUT_EN + p * 4, 1);
        if c.generacion == Generacion::E2 { self.configurar_bmac2(c)? } else { self.configurar_bmac1(c)? }
        c.escribir(r::NIG_REG_XGXS_SERDES0_MODE_SEL + p * 4, 1);
        c.escribir(r::NIG_REG_XGXS_LANE_SEL_P0 + p * 4, 0);
        c.escribir(r::NIG_REG_EGRESS_EMAC0_PORT + p * 4, 0);
        c.escribir(r::NIG_REG_BMAC0_PAUSE_OUT_EN + p * 4, u32::from(self.pausa_envio()));
        c.escribir(r::NIG_REG_EGRESS_EMAC0_OUT_EN + p * 4, 0);
        c.escribir(r::NIG_REG_EMAC0_IN_EN + p * 4, 0);
        c.escribir(r::NIG_REG_EMAC0_PAUSE_OUT_EN + p * 4, 0);
        c.escribir(r::NIG_REG_BMAC0_IN_EN + p * 4, 1);
        c.escribir(r::NIG_REG_BMAC0_OUT_EN + p * 4, 1);
        self.v.mac = Mac::Bmac;
        Ok(())
    }

    /// El BMAC está fuera de reinicio y se deja leer.
    pub fn bmac_vivo(&self, c: &Chip) -> bool {
        let p = self.sitio.puerto;
        c.leer(r::MISC_REG_RESET_REG_2) & r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0 << p != 0
            && c.leer(r::NIG_REG_BMAC0_REGS_OUT_EN + p * 4) != 0
    }

    pub fn apagar_bmac(&self, c: &mut Chip) -> Result<(), Fallo> {
        if !self.bmac_vivo(c) {
            return Ok(());
        }
        let control = if c.generacion == Generacion::E2 {
            r::BIGMAC2_REGISTER_BMAC_CONTROL
        } else {
            r::BIGMAC_REGISTER_BMAC_CONTROL
        };
        let en = base_bmac(self.sitio.puerto) + control;
        let mut v = [0u32; 2];
        c.leer_ancho(en, &mut v)?;
        c.escribir64(en, v[0] & !r::BMAC_CONTROL_RX_ENABLE, v[1])?;
        espera::pausa_ms(1);
        Ok(())
    }

    /// Créditos del bloque de salida de los 57710 y 57711 según la velocidad.
    fn creditos_pbf(&self, c: &Chip) -> Result<(), Fallo> {
        let p = self.sitio.puerto;
        c.escribir(r::PBF_REG_DISABLE_NEW_TASK_PROC_P0 + p * 4, 1);
        let esperados = c.leer(r::PBF_REG_P0_INIT_CRD + p * 4);
        let vacio = espera::hasta(5_000_000, || c.leer(r::PBF_REG_P0_CREDIT + p * 8) == esperados);
        if !vacio {
            c.escribir(r::PBF_REG_DISABLE_NEW_TASK_PROC_P0 + p * 4, 0);
            return Err(Fallo::plazo("vaciar la salida del puerto antes de cambiar la velocidad"));
        }
        let creditos = if self.pausa_recepcion() || self.v.velocidad < 10_000 {
            c.escribir(r::PBF_REG_P0_PAUSE_ENABLE + p * 4, 1);
            c.escribir(r::PBF_REG_P0_ARB_THRSH + p * 4, 0);
            778
        } else {
            let umbral = TRAMA_MAXIMA / 16;
            c.escribir(r::PBF_REG_P0_PAUSE_ENABLE + p * 4, 0);
            c.escribir(r::PBF_REG_P0_ARB_THRSH + p * 4, umbral);
            umbral + 553 - 22
        };
        c.escribir(r::PBF_REG_P0_INIT_CRD + p * 4, creditos);
        c.escribir(r::PBF_REG_INIT_P0 + p * 4, 1);
        espera::pausa_ms(5);
        c.escribir(r::PBF_REG_INIT_P0 + p * 4, 0);
        c.escribir(r::PBF_REG_DISABLE_NEW_TASK_PROC_P0 + p * 4, 0);
        Ok(())
    }

    /// Enciende el MAC que toca a la velocidad que tiene el enlace.
    pub fn encender_mac(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let rapido = self.v.velocidad >= 10_000;
        if c.e3() {
            if rapido { self.encender_xmac(c) } else { self.encender_umac(c) }
            return Ok(());
        }
        if rapido {
            self.encender_bmac(c)?;
        } else {
            self.programar_emac(c);
            self.encender_emac(c);
        }
        if c.e1x() { self.creditos_pbf(c) } else { Ok(()) }
    }

    /// Deja de recibir y enviar por el MAC, sea cual sea.
    pub fn callar_macs(&self, c: &mut Chip) -> Result<(), Fallo> {
        if c.e3() {
            self.mover_xmac(c, false);
            self.mover_umac(c, false);
            return Ok(());
        }
        self.apagar_bmac(c)
    }
}
