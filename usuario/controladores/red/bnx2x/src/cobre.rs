//! Los PHY externos de cobre: BCM8481, 84823, 84833, 84834 y 84858 (10GBASE-T),
//! SFX7101 (10GBASE-T, solo 10 Gbit/s) y BCM54616/54618SE (1000BASE-T).

use alloc::format;
use alloc::string::String;

use controlador::{Fallo, espera};

use crate::chip::Chip;
use crate::enlace::{Enlace, Luz};
use crate::hsi as h;
use crate::opticos::{esperar_reinicio, reiniciar_externo};
use crate::patillas::{self, Nivel};
use crate::phy::{Modelo, Phy, rasgo, sabe};
use crate::regs as r;

const PMA: u32 = r::MDIO_PMA_DEVAD;
const AN: u32 = r::MDIO_AN_DEVAD;
const CTL: u32 = r::MDIO_CTL_DEVAD;
/// Lo que tardan en cruzar el PHY una trama y la señal de despertar, para el
/// ahorro de energía.
const DEMORA_FIJA: u32 = 1193;
const PLAZO_ORDEN_US: u64 = 600_000;

/// Registros comunes de los PHY de 1 Gbit/s de la cláusula 22.
mod gphy {
    pub const ESTADO: u32 = 1;
    pub const ANUNCIO: u32 = 4;
    pub const OTRO: u32 = 5;
    pub const EXPANSION: u32 = 6;
    pub const CONTROL_1G: u32 = 9;
    pub const ESTADO_1G: u32 = 0xa;
    pub const AUXILIAR: u32 = 0x18;
}

/// Qué se pide al otro extremo por debajo de 10 Gbit/s, en los registros de la
/// cláusula 22: control, 10/100 y 1000.
fn anuncio_lento(phy: &Phy, todo_10m: bool, mii: u32, an_100: u32, an_1000: u32) -> (u32, u32, u32) {
    let p = phy.pedido;
    let negociar = 1 << 9 | 1 << 12;
    let mut mii = mii & !(1 << 6 | 1 << 8 | 1 << 9 | 1 << 12 | 1 << 13);
    let mut an_100 = an_100 & !(1 << 5 | 1 << 6 | 1 << 7 | 1 << 8);
    let mut an_1000 = an_1000 & !(1 << 8 | 1 << 9);
    if p.velocidad == 1000 || p.velocidad == 0 && p.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G) {
        an_1000 |= 1 << 8 | if p.completo { 1 << 9 } else { 0 };
        mii |= negociar;
    }
    if p.velocidad == 0 {
        let clases = [
            (r::PORT_HW_CFG_SPEED_CAPABILITY_D0_100M_FULL, sabe::M100, 1 << 8),
            (r::PORT_HW_CFG_SPEED_CAPABILITY_D0_100M_HALF, sabe::M100_MEDIO, 1 << 7),
            (r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_FULL, sabe::M10, 1 << 6),
            (r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_HALF, sabe::M10_MEDIO, 1 << 5),
        ];
        for (capacidad, saber, bit) in clases {
            let es_10m = bit <= 1 << 6;
            if p.anuncia(capacidad) && (!es_10m || todo_10m || phy.sabe & saber != 0) {
                an_100 |= bit;
                mii |= negociar;
            }
        }
    }
    if p.completo {
        mii |= 1 << 8;
    }
    (mii, an_100, an_1000)
}

/// Las patillas que reinician los 8483x de los dos caminos.
fn patillas_de_reinicio(c: &Chip, shmem: [u32; 2]) -> u32 {
    let mut todas = 0;
    for base in shmem {
        let n = if c.e3() {
            let v = c.leer(base + h::shmem_region__dev_info__port_hw_config__e3_cmn_pin_cfg as u32);
            ((v & r::PORT_HW_CFG_E3_PHY_RESET_MASK) >> r::PORT_HW_CFG_E3_PHY_RESET_SHIFT)
                .checked_sub(r::PIN_CFG_GPIO0_P0)
        } else {
            let v = c.leer(base + h::shmem_region__dev_info__port_hw_config__default_cfg as u32);
            (v & r::PORT_HW_CFG_EXT_PHY_GPIO_RST_MASK)
                .checked_sub(r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO0_P0)
                .map(|v| v >> r::PORT_HW_CFG_EXT_PHY_GPIO_RST_SHIFT)
        };
        // Solo hay ocho patillas: otra cosa es que la placa no la dice.
        if let Some(n) = n.filter(|n| *n < 8) {
            todas |= 1 << n;
        }
    }
    todas
}

/// Pulsa el reinicio de los 8483x de los dos caminos.
pub fn reiniciar_con_buzon(c: &Chip, caminos: &[(u32, u32); 2]) -> Result<(), Fallo> {
    let cuales = patillas_de_reinicio(c, [caminos[0].0, caminos[1].0]);
    patillas::poner_varias(c, cuales, Nivel::Bajo)?;
    espera::pausa_us(10);
    patillas::poner_varias(c, cuales, Nivel::Alto)
}

impl Enlace {
    fn puerto_cobre(&self, c: &Chip) -> u32 {
        if c.e1x() { self.sitio.puerto } else { c.camino() }
    }

    fn luz_de_phy(&self, cual: u32) -> bool {
        self.modo_led == cual
    }

    /// El 84833 de algunas placas es en realidad un 84858.
    fn es_84858(&self, phy: &Phy) -> bool {
        phy.modelo == Modelo::B84858 || self.atributos & r::LINK_ATTR_84858 != 0
    }

    /// Una orden al firmware de un 8483x o 84858 por su buzón. `forzar` la
    /// manda aunque el firmware no haya dicho que está listo.
    fn ordenar(&self, c: &Chip, phy: &Phy, orden: u32, datos: &[u32], forzar: bool) -> Result<(), Fallo> {
        let estado = r::MDIO_848xx_CMD_HDLR_STATUS;
        let nuevo = self.es_84858(phy);
        let texto = format!("la orden {:#x} al PHY {}", orden, phy.modelo.nombre());
        if forzar && !nuevo {
            phy.escribir(c, CTL, estado, r::PHY84833_STATUS_CMD_OPEN_OVERRIDE);
        }
        let mut v = 0;
        let acabado = |v: u32| {
            v == r::PHY84833_STATUS_CMD_COMPLETE_PASS || v == r::PHY84833_STATUS_CMD_COMPLETE_ERROR
        };
        let libre = espera::hasta(PLAZO_ORDEN_US, || {
            v = phy.leer(c, CTL, estado);
            if nuevo {
                v != r::PHY84858_STATUS_CMD_IN_PROGRESS && v != r::PHY84858_STATUS_CMD_SYSTEM_BUSY
            } else {
                v == r::PHY84833_STATUS_CMD_OPEN_FOR_CMDS
            }
        });
        if !libre {
            if !nuevo && acabado(v) {
                phy.escribir(c, CTL, estado, r::PHY84833_STATUS_CMD_CLEAR_COMPLETE);
            }
            return Err(Fallo::plazo(&texto));
        }
        for (i, d) in datos.iter().enumerate() {
            phy.escribir(c, CTL, r::MDIO_848xx_CMD_HDLR_DATA1 + i as u32, *d);
        }
        phy.escribir(c, CTL, r::MDIO_848xx_CMD_HDLR_COMMAND, orden);
        let hecho = espera::hasta(PLAZO_ORDEN_US, || {
            v = phy.leer(c, CTL, estado);
            acabado(v)
        });
        if !nuevo && acabado(v) {
            phy.escribir(c, CTL, estado, r::PHY84833_STATUS_CMD_CLEAR_COMPLETE);
        }
        if !hecho {
            return Err(Fallo::plazo(&texto));
        }
        if v == r::PHY84833_STATUS_CMD_COMPLETE_ERROR {
            return Err(Fallo::protocolo(format!("{}: el PHY la rechazó", texto)));
        }
        Ok(())
    }

    fn version_848xx(&self, c: &Chip, phy: &Phy) {
        if phy.modelo.con_buzon() {
            let v = phy.leer(c, CTL, 0x400f);
            phy.apuntar_version(c, if phy.modelo == Modelo::B84858 { v } else { v & 0xfff });
            return;
        }
        // En los demás se le pide a su procesador leyendo la memoria 0xc200.
        let pedir = |lista: &[(u32, u32, u32)]| {
            phy.escribir_lista(c, lista);
            espera::hasta(2_000, || phy.leer(c, PMA, 0xa818) & 1 != 0)
        };
        let listo = pedir(&[
            (PMA, 0xa819, 0x0014),
            (PMA, 0xa81a, 0xc200),
            (PMA, 0xa81b, 0x0000),
            (PMA, 0xa81c, 0x0300),
            (PMA, 0xa817, 0x0009),
        ]) && pedir(&[(PMA, 0xa819, 0x0000), (PMA, 0xa81a, 0xc200), (PMA, 0xa817, 0x000a)]);
        let version =
            if listo { phy.leer(c, PMA, 0xa81c) << 16 | phy.leer(c, PMA, 0xa81b) } else { 0 };
        phy.apuntar_version(c, version);
    }

    /// Qué señal enciende cada luz del PHY.
    fn preparar_luces_848xx(&self, c: &Chip, phy: &Phy) {
        let nuevo = phy.modelo == Modelo::B84858;
        if nuevo {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_8481_LED5_MASK, 0x90);
        }
        phy.escribir(c, PMA, r::MDIO_PMA_REG_8481_LED3_BLINK, if nuevo { 0xf } else { 0 });
        let senal = 0x92 | if nuevo { 2 << 12 } else { 0 };
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_8481_LINK_SIGNAL, 0x1ff, senal);
        phy.escribir_lista(
            c,
            &[
                (PMA, r::MDIO_PMA_REG_8481_LED1_MASK, 0x80),
                (PMA, r::MDIO_PMA_REG_8481_LED2_MASK, 0x18),
                (PMA, r::MDIO_PMA_REG_8481_LED3_MASK, 0x06),
                (PMA, r::MDIO_PMA_REG_84823_CTL_SLOW_CLK_CNT_HIGH, r::MDIO_PMA_REG_84823_BLINK_RATE_VAL_15P9HZ),
                (AN, 0xfffb, 0xfffd),
            ],
        );
        let en = if phy.modelo.con_buzon() {
            r::MDIO_PMA_REG_84833_CTL_LED_CTL_1
        } else {
            r::MDIO_PMA_REG_84823_CTL_LED_CTL_1
        };
        let actividad = if nuevo { r::MDIO_PMA_REG_84858_ALLOW_GPHY_ACT } else { 0 };
        phy.cambiar(c, PMA, en, 0, r::MDIO_PMA_REG_84823_LED3_STRETCH_EN | actividad);
    }

    /// Lo común de todos: avisos, luces y qué velocidades se anuncian.
    fn negociar_848xx(&mut self, c: &Chip, phy: &Phy) {
        if phy.modelo.con_buzon() {
            self.version_848xx(c, phy);
        }
        // Sus avisos quedan retenidos hasta que se rearman.
        c.poner(r::NIG_REG_LATCH_BC_0 + self.sitio.puerto * 4, 1 << r::NIG_LATCH_BC_ENABLE_MI_INT);
        self.preparar_luces_848xx(c, phy);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 0);
        self.anunciar_pausa(c, phy);
        let (mut mii, mut an_100, an_1000) = anuncio_lento(
            phy,
            false,
            phy.leer(c, AN, r::MDIO_AN_REG_8481_LEGACY_MII_CTRL),
            phy.leer(c, AN, r::MDIO_AN_REG_8481_LEGACY_AN_ADV),
            phy.leer(c, AN, r::MDIO_AN_REG_8481_1000T_CTRL),
        );
        phy.escribir(c, AN, r::MDIO_AN_REG_8481_1000T_CTRL, an_1000);
        let lento = matches!(phy.pedido.velocidad, 100 | 10);
        if lento {
            // A velocidad fija hay que cruzar los pares a mano.
            phy.escribir(c, AN, r::MDIO_AN_REG_8481_AUX_CTRL, 1 << 15 | 1 << 9 | 7);
        }
        if phy.pedido.velocidad == 100 {
            mii |= 1 << 13;
            an_100 |= 1 << 8 | 1 << 7;
        }
        phy.escribir(c, AN, r::MDIO_AN_REG_8481_LEGACY_AN_ADV, an_100);
        // Los de buzón renegocian solos al cambiar el anuncio.
        if !phy.modelo.con_buzon() || mii & 1 << 12 == 0 {
            phy.escribir(c, AN, r::MDIO_AN_REG_8481_LEGACY_MII_CTRL, mii);
        }
        let g10 = phy.pedido.velocidad == 10_000
            || phy.pedido.velocidad == 0 && phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G);
        if g10 {
            phy.cambiar(c, AN, r::MDIO_AN_REG_8481_10GBASE_T_AN_CTRL, 0, 0x1000);
            phy.escribir(c, AN, r::MDIO_AN_REG_CTRL, 0x3200);
        } else {
            phy.escribir(c, AN, r::MDIO_AN_REG_8481_10GBASE_T_AN_CTRL, 1);
        }
    }

    pub fn iniciar_8481(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Alto, self.sitio.puerto)?;
        reiniciar_externo(c, self.sitio.puerto)?;
        esperar_reinicio(c, &phy)?;
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 1 << 15);
        self.negociar_848xx(c, &phy);
        Ok(())
    }

    pub fn iniciar_848x3(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        let con_buzon = phy.modelo.con_buzon();
        espera::pausa_ms(1);
        if phy.modelo == Modelo::B84823 {
            patillas::poner(c, r::MISC_REGISTERS_GPIO_3, Nivel::Alto, self.puerto_cobre(c))?;
        } else {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 0x8000);
        }
        esperar_reinicio(c, &phy)?;
        espera::pausa_ms(50);
        if !con_buzon {
            // El 84823 se reinicia por su firmware solo si el chip le habla a
            // 10 Gbit/s.
            let velocidad = core::mem::replace(&mut self.v.velocidad, 10_000);
            self.fijar_xgxs(c);
            self.v.velocidad = velocidad;
        }
        if phy.modelo != Modelo::B84858 && phy.leer(c, AN, r::MDIO_AN_REG_848xx_ID_MSB) == r::BCM84858_PHY_ID {
            self.atributos |= r::LINK_ATTR_84858;
            self.apuntar_atributos(c);
        }

        // Por dónde le llega el tráfico y a cuál de los dos medios da prioridad.
        let quitar = r::MDIO_CTL_REG_84823_MEDIA_MAC_MASK
            | r::MDIO_CTL_REG_84823_MEDIA_LINE_MASK
            | r::MDIO_CTL_REG_84823_MEDIA_COPPER_CORE_DOWN
            | r::MDIO_CTL_REG_84823_MEDIA_PRIORITY_MASK
            | r::MDIO_CTL_REG_84823_MEDIA_FIBER_1G;
        let mut poner = if c.e3() {
            0
        } else {
            r::MDIO_CTL_REG_84823_CTRL_MAC_XFI | r::MDIO_CTL_REG_84823_MEDIA_LINE_XAUI_L
        };
        let mut encender = true;
        match self.preferido() {
            r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY_PRIORITY => {
                poner |= r::MDIO_CTL_REG_84823_MEDIA_PRIORITY_COPPER;
            }
            r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY_PRIORITY => {
                poner |= r::MDIO_CTL_REG_84823_MEDIA_PRIORITY_FIBER;
            }
            r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY => {
                poner |= r::MDIO_CTL_REG_84823_MEDIA_COPPER_CORE_DOWN;
                encender = false;
            }
            _ => {}
        }
        if self.phys[2].pedido.velocidad == 1000 {
            poner |= r::MDIO_CTL_REG_84823_MEDIA_FIBER_1G;
        }
        phy.cambiar(c, CTL, r::MDIO_CTL_REG_84823_MEDIA, quitar, poner);

        if con_buzon {
            let pares = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__xgbt_phy_cfg))
                & r::PORT_HW_CFG_RJ45_PAIR_SWAP_MASK;
            if pares != 0 {
                let listo = self.ordenar(c, &phy, r::PHY848xx_CMD_SET_PAIR_SWAP, &[0, pares], true);
                self.anotar_si_falla(listo);
            }
            let datos = [0, 0, DEMORA_FIJA + 1, DEMORA_FIJA];
            let listo = self.ordenar(c, &phy, r::PHY848xx_CMD_SET_EEE_MODE, &datos, false);
            self.anotar_si_falla(listo);
        }
        if encender {
            self.negociar_848xx(c, &phy);
        } else {
            self.version_848xx(c, &phy);
        }
        if phy.modelo == Modelo::B84823 {
            let fabrica = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__default_cfg));
            let bit = r::MDIO_CTL_REG_84823_USER_CTRL_CMS;
            let poner = if fabrica & r::PORT_HW_CFG_ENABLE_CMS_MASK != 0 { bit } else { 0 };
            phy.cambiar(c, CTL, r::MDIO_CTL_REG_84823_USER_CTRL_REG, bit, poner);
        }

        self.ahorro_848xx(c, &phy);
        if phy.modelo == Modelo::B84833 {
            // Ajustes de su parte de 1 Gbit/s para cables largos.
            phy.cambiar(c, AN, r::MDIO_AN_REG_8481_AUX_CTRL, 0, 0x4000);
            phy.cambiar(c, AN, r::MDIO_AN_REG_8481_1G_100T_EXT_CTRL, 0, 1);
            phy.escribir(c, AN, r::MDIO_AN_REG_8481_EXPANSION_REG_ACCESS, 0xf46);
            phy.cambiar(c, AN, r::MDIO_AN_REG_8481_EXPANSION_REG_RD_RW, 0, 0x4000);
        }
        if con_buzon {
            phy.cambiar(c, CTL, r::MDIO_84833_TOP_CFG_XGPHY_STRAP1, r::MDIO_84833_SUPER_ISOLATE, 0);
        }
        Ok(())
    }

    fn ahorro_848xx(&mut self, c: &Chip, phy: &Phy) {
        let version = phy.leer(c, CTL, r::MDIO_84833_TOP_CFG_FW_REV);
        let puede = version >= r::MDIO_84833_TOP_CFG_FW_EEE
            && version != r::MDIO_84833_TOP_CFG_FW_NO_EEE
            && self.hay_ahorro(c);
        if !puede {
            self.v.ahorro &= !r::SHMEM_EEE_SUPPORTED_MASK;
            return;
        }
        self.preparar_ahorro(c, r::SHMEM_EEE_10G_ADV);
        let si = phy.pedido.completo && self.quiere_ahorro(c);
        match self.ordenar(c, phy, r::PHY848xx_CMD_SET_EEE_MODE, &[u32::from(si)], false) {
            Ok(()) if si => self.anunciar_ahorro(c, phy, r::SHMEM_EEE_10G_ADV),
            Ok(()) => self.apagar_ahorro(c, phy),
            Err(e) => self.anotar_si_falla(Err(e)),
        }
    }

    pub fn estado_848xx(&mut self, c: &Chip, i: usize) -> bool {
        let phy = self.phys[i];
        phy.leer(c, AN, 0xfffa);
        let arriba;
        if phy.leer(c, PMA, r::MDIO_PMA_REG_8481_PMD_SIGNAL) & 1 << 11 != 0 {
            self.v.velocidad = 10_000;
            self.v.completo = true;
            arriba = true;
            self.negociacion_externa(c, &phy);
        } else {
            phy.escribir(c, AN, r::MDIO_AN_REG_8481_EXPANSION_REG_ACCESS, 0xf42);
            let v = phy.leer(c, AN, r::MDIO_AN_REG_8481_EXPANSION_REG_RD_RW);
            self.v.velocidad = match v >> 9 & 3 {
                0 => 10,
                1 => 100,
                2 => 1000,
                _ => 0,
            };
            arriba = v & 1 << 11 != 0 && self.v.velocidad != 0;
            if arriba {
                self.v.completo = v & 1 << 8 != 0;
                if phy.leer(c, AN, r::MDIO_AN_REG_8481_LEGACY_MII_STATUS) & 1 << 5 != 0 {
                    self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE;
                }
                if phy.leer(c, AN, r::MDIO_AN_REG_8481_LEGACY_AN_EXPANSION) & 1 == 0 {
                    self.v.estado |= r::LINK_STATUS_PARALLEL_DETECTION_USED;
                }
            }
        }
        if !arriba {
            return false;
        }
        self.flujo_externo(c, &phy);
        let otro = phy.leer(c, AN, r::MDIO_AN_REG_CL37_FC_LP);
        let otro_1g = phy.leer(c, AN, r::MDIO_AN_REG_1000T_STATUS);
        self.anotar_otro_cobre(otro, otro_1g);
        if phy.leer(c, AN, r::MDIO_AN_REG_MASTER_STATUS) & 1 << 11 != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_10GXFD_CAPABLE;
        }
        if phy.modelo.con_buzon() {
            self.resolver_ahorro(c, &phy);
        }
        true
    }

    /// Lo que anuncia el otro extremo hasta 1 Gbit/s.
    fn anotar_otro_cobre(&mut self, hasta_100: u32, de_1000: u32) {
        let clases = [
            (hasta_100, 5, r::LINK_STATUS_LINK_PARTNER_10THD_CAPABLE),
            (hasta_100, 6, r::LINK_STATUS_LINK_PARTNER_10TFD_CAPABLE),
            (hasta_100, 7, r::LINK_STATUS_LINK_PARTNER_100TXHD_CAPABLE),
            (hasta_100, 8, r::LINK_STATUS_LINK_PARTNER_100TXFD_CAPABLE),
            (hasta_100, 9, r::LINK_STATUS_LINK_PARTNER_100T4_CAPABLE),
            (de_1000, 10, r::LINK_STATUS_LINK_PARTNER_1000THD_CAPABLE),
            (de_1000, 11, r::LINK_STATUS_LINK_PARTNER_1000TFD_CAPABLE),
        ];
        for (v, bit, apunte) in clases {
            if v >> bit & 1 != 0 {
                self.v.estado |= apunte;
            }
        }
    }

    pub fn luces_848xx(&self, c: &Chip, phy: &Phy, luz: Luz) {
        let nuevo = phy.modelo == Modelo::B84858;
        let mascaras = |lista: &[(u32, u32)]| {
            for (en, v) in lista {
                phy.escribir(c, PMA, *en, *v);
            }
        };
        let (uno, dos, tres, cinco) = (
            r::MDIO_PMA_REG_8481_LED1_MASK,
            r::MDIO_PMA_REG_8481_LED2_MASK,
            r::MDIO_PMA_REG_8481_LED3_MASK,
            r::MDIO_PMA_REG_8481_LED5_MASK,
        );
        let senal = r::MDIO_PMA_REG_8481_LINK_SIGNAL;
        let las_lleva_el_phy = self.luz_de_phy(r::SHARED_HW_CFG_LED_EXTPHY1);
        match luz {
            Luz::Apagada if las_lleva_el_phy => mascaras(&[(uno, 0), (dos, 0), (tres, 0), (cinco, 0)]),
            Luz::Apagada => {
                mascaras(&[(uno, 0)]);
                if nuevo {
                    mascaras(&[(dos, 0), (tres, 0)]);
                }
            }
            Luz::Normal if las_lleva_el_phy => {
                if phy.leer(c, PMA, senal) & r::MDIO_PMA_REG_8481_LINK_SIGNAL_LED4_ENABLE_MASK == 0 {
                    phy.escribir(c, PMA, senal, 0xa492);
                }
                mascaras(&[(uno, 0x10), (dos, 0x80), (tres, 0x98), (cinco, 0x40)]);
            }
            Luz::Normal => {
                mascaras(&[(uno, if self.luz_de_phy(r::SHARED_HW_CFG_LED_EXTPHY2) { 0x98 } else { 0x80 })]);
                phy.cambiar(c, PMA, senal, 7 << 6, 1 << 6);
                if nuevo {
                    mascaras(&[(dos, 0x18), (tres, 0x06)]);
                }
                if phy.modelo == Modelo::B84834 {
                    mascaras(&[(r::MDIO_PMA_REG_8481_SIGNAL_MASK, 0x40)]);
                }
            }
        }
        if c.e3() {
            // Un cambio de luces deja un aviso falso en el Warpcore: se lee para
            // darlo por visto.
            phy.leer(c, r::MDIO_WC_DEVAD, r::MDIO_WC_REG_GP2_STATUS_GP_2_1);
        }
    }

    /// La patilla de reinicio del PHY en los 578xx.
    fn reinicio_e3(&self, c: &Chip) -> u32 {
        let v = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_cmn_pin_cfg));
        (v & r::PORT_HW_CFG_E3_PHY_RESET_MASK) >> r::PORT_HW_CFG_E3_PHY_RESET_SHIFT
    }

    /// Lee y cambia uno de los registros escondidos del 54618.
    fn sombra(&self, c: &Chip, phy: &Phy, cual: u32, quitar: u32, poner: u32) {
        phy.escribir22(c, r::MDIO_REG_GPHY_SHADOW, cual);
        let v = phy.leer22(c, r::MDIO_REG_GPHY_SHADOW);
        phy.escribir22(c, r::MDIO_REG_GPHY_SHADOW, r::MDIO_REG_GPHY_SHADOW_WR_ENA | v & !quitar | poner);
    }

    pub fn iniciar_54618(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        espera::pausa_ms(1);
        patillas::poner_de_placa(c, self.reinicio_e3(c), true)?;
        espera::pausa_ms(50);
        phy.escribir22(c, r::MDIO_PMA_REG_CTRL, 0x8000);
        esperar_reinicio(c, &phy)?;
        espera::pausa_ms(50);
        // La cuarta luz hace de aviso, y solo por cambios del enlace.
        self.sombra(c, &phy, r::MDIO_REG_GPHY_SHADOW_LED_SEL2, 0xf << 4, 6 << 4);
        phy.escribir22(c, r::MDIO_REG_INTR_MASK, !r::MDIO_REG_INTR_MASK_LINK_STATUS);
        self.sombra(c, &phy, r::MDIO_REG_GPHY_SHADOW_AUTO_DET_MED, 0, r::MDIO_REG_GPHY_SHADOW_INVERT_FIB_SD);

        self.v.anuncio = self.anuncio_ieee(&phy);
        let ambos = r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_BOTH;
        let asimetrica = r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_ASYMMETRIC;
        let mut pausa = 0;
        if self.v.anuncio & asimetrica == asimetrica {
            pausa |= r::MDIO_AN_REG_ADV_PAUSE_ASYMMETRIC;
        }
        if self.v.anuncio & ambos == ambos {
            pausa |= r::MDIO_AN_REG_ADV_PAUSE_PAUSE;
        }
        let (mut mii, an_100, an_1000) = anuncio_lento(
            &phy,
            true,
            phy.leer22(c, r::MDIO_PMA_REG_CTRL),
            phy.leer22(c, gphy::ANUNCIO) & !(1 << 10 | 1 << 11),
            phy.leer22(c, gphy::CONTROL_1G),
        );
        phy.escribir22(c, gphy::CONTROL_1G, an_1000);
        phy.leer22(c, gphy::CONTROL_1G);
        if matches!(phy.pedido.velocidad, 100 | 10) {
            phy.escribir22(c, gphy::AUXILIAR, 1 << 15 | 1 << 9 | 7);
        }
        if phy.pedido.velocidad == 100 {
            mii |= 1 << 13;
        }

        if phy.tiene(rasgo::AHORRO) && self.hay_ahorro(c) {
            phy.escribir22(
                c,
                r::MDIO_REG_GPHY_EXP_ACCESS,
                r::MDIO_REG_GPHY_EXP_ACCESS_TOP | r::MDIO_REG_GPHY_EXP_TOP_2K_BUF,
            );
            let puerta = phy.leer22(c, r::MDIO_REG_GPHY_EXP_ACCESS_GATE);
            phy.escribir22(c, r::MDIO_REG_GPHY_EXP_ACCESS_GATE, puerta & !1);
            self.preparar_ahorro(c, r::SHMEM_EEE_1G_ADV);
            if phy.pedido.completo && self.quiere_ahorro(c) {
                self.anunciar_ahorro(c, &phy, r::SHMEM_EEE_1G_ADV);
            } else {
                self.apagar_ahorro(c, &phy);
            }
        } else {
            self.v.ahorro &= !(r::SHMEM_EEE_1G_ADV << r::SHMEM_EEE_SUPPORTED_SHIFT);
            if phy.tiene(rasgo::AHORRO) {
                phy.escribir(c, AN, r::MDIO_AN_REG_EEE_ADV, 0);
            }
        }
        phy.escribir22(c, gphy::ANUNCIO, an_100 | pausa);
        phy.escribir22(c, r::MDIO_PMA_REG_CTRL, mii);
        Ok(())
    }

    pub fn estado_54618(&mut self, c: &Chip, i: usize) -> bool {
        let phy = self.phys[i];
        let v = phy.leer22(c, r::MDIO_REG_GPHY_AUX_STATUS);
        phy.leer22(c, r::MDIO_REG_INTR_STATUS);
        if v & 1 << 2 == 0 {
            return false;
        }
        (self.v.velocidad, self.v.completo) = match v >> 8 & 7 {
            7 => (1000, true),
            6 => (1000, false),
            5 => (100, true),
            3 => (100, false),
            2 => (10, true),
            1 => (10, false),
            _ => (0, true),
        };
        let negociado = phy.leer22(c, gphy::ESTADO) & 1 << 5 != 0;
        if negociado {
            self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE;
        }
        if phy.leer22(c, gphy::EXPANSION) & 1 == 0 {
            self.v.estado |= r::LINK_STATUS_PARALLEL_DETECTION_USED;
        }
        self.flujo_externo(c, &phy);
        if negociado {
            let otro = phy.leer22(c, gphy::OTRO);
            let otro_1g = phy.leer22(c, gphy::ESTADO_1G);
            self.anotar_otro_cobre(otro, otro_1g);
            if phy.tiene(rasgo::AHORRO) && self.hay_ahorro(c) {
                self.resolver_ahorro(c, &phy);
            }
        }
        true
    }

    pub fn luces_54618(&self, c: &Chip, phy: &Phy, luz: Luz) {
        let v = match luz {
            Luz::Apagada => 0xee,
            Luz::Normal => 0x01,
        };
        self.sombra(c, phy, r::MDIO_REG_GPHY_SHADOW_LED_SEL1, 0xff, v);
    }

    pub fn iniciar_7101(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Alto, self.sitio.puerto)?;
        reiniciar_externo(c, self.sitio.puerto)?;
        esperar_reinicio(c, &phy)?;
        phy.escribir(c, PMA, r::MDIO_PMA_LASI_CTRL, 1);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_7107_LED_CNTL, 1 << 3);
        self.anunciar_pausa(c, &phy);
        phy.cambiar(c, AN, r::MDIO_AN_REG_CTRL, 0, 0x200);
        let version =
            phy.leer(c, PMA, r::MDIO_PMA_REG_7101_VER1) << 16 | phy.leer(c, PMA, r::MDIO_PMA_REG_7101_VER2);
        phy.apuntar_version(c, version);
        Ok(())
    }

    pub fn estado_7101(&mut self, c: &Chip, i: usize) -> bool {
        let phy = self.phys[i];
        phy.leer_dos(c, PMA, r::MDIO_PMA_LASI_STAT);
        if phy.leer_dos(c, PMA, r::MDIO_PMA_REG_STATUS).1 & 4 == 0 {
            return false;
        }
        self.v.velocidad = 10_000;
        self.v.completo = true;
        self.negociacion_externa(c, &phy);
        self.flujo_externo(c, &phy);
        if phy.leer(c, AN, r::MDIO_AN_REG_MASTER_STATUS) & 1 << 11 != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_10GXFD_CAPABLE;
        }
        true
    }

    pub fn luces_7101(&self, c: &Chip, phy: &Phy, luz: Luz) {
        phy.escribir(c, PMA, r::MDIO_PMA_REG_7107_LINK_LED_CNTL, if luz == Luz::Apagada { 2 } else { 0 });
    }

    pub fn apagar_cobre(&self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        match phy.modelo {
            Modelo::B8481 => {
                phy.escribir(c, AN, r::MDIO_AN_REG_CTRL, 0);
                phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 1);
                Ok(())
            }
            Modelo::B84823 => patillas::poner(c, r::MISC_REGISTERS_GPIO_3, Nivel::Bajo, self.puerto_cobre(c)),
            Modelo::B54618 => {
                phy.escribir22(c, r::MDIO_PMA_REG_CTRL, 0x800);
                patillas::poner_de_placa(c, self.reinicio_e3(c), false)
            }
            _ => {
                phy.cambiar(c, CTL, r::MDIO_84833_TOP_CFG_XGPHY_STRAP1, 0, r::MDIO_84833_SUPER_ISOLATE);
                Ok(())
            }
        }
    }

    /// Deja sin funcionar el PHY: solo tras una avería del ventilador.
    pub fn cortar_externo(&self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        let bajar = |patilla: u32, puerto: u32| patillas::poner(c, patilla, Nivel::Bajo, puerto);
        match phy.modelo {
            Modelo::Sfx7101 => {
                bajar(r::MISC_REGISTERS_GPIO_2, self.sitio.puerto)?;
                bajar(r::MISC_REGISTERS_GPIO_1, self.sitio.puerto)
            }
            Modelo::B8727 => bajar(r::MISC_REGISTERS_GPIO_1, u32::from(patillas::cruzados(c)) ^ 1),
            Modelo::B8481 => {
                bajar(r::MISC_REGISTERS_GPIO_1, 0)?;
                bajar(r::MISC_REGISTERS_GPIO_1, 1)
            }
            m if m.con_buzon() => {
                phy.escribir(
                    c,
                    AN,
                    r::MDIO_AN_REG_8481_LEGACY_MII_CTRL,
                    r::MDIO_AN_REG_8481_MII_CTRL_FORCE_1G,
                );
                phy.escribir(
                    c,
                    AN,
                    r::MDIO_AN_REG_8481_1G_100T_EXT_CTRL,
                    r::MIDO_AN_REG_8481_EXT_CTRL_FORCE_LEDS_OFF,
                );
                let otra = c.leer(self.sitio.shmem2 + h::shmem2_region__other_shmem_base_addr as u32);
                patillas::poner_varias(c, patillas_de_reinicio(c, [self.sitio.shmem, otra]), Nivel::Bajo)?;
                espera::pausa_us(10);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// La versión del firmware de un PHY, escrita como la escribe su fabricante.
pub fn texto_version(phy: &Phy, v: u32) -> String {
    match phy.modelo {
        Modelo::B84858 => format!("{:x}.{:x}.{:x}", v >> 7 & 0x1f, v & 0x7f, v >> 12 & 0xf),
        Modelo::B84833 | Modelo::B84834 | Modelo::B8481 | Modelo::B84823 => {
            format!("{:x}.{:x}", v >> 7 & 0x1f, v & 0x7f)
        }
        Modelo::Sfx7101 => v
            .to_le_bytes()
            .iter()
            .map(|b| if b.is_ascii_graphic() { *b as char } else { ' ' })
            .collect(),
        _ => format!("{:x}.{:x}", v >> 16, v & 0xffff),
    }
}
