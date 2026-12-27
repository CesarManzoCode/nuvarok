//! El Warpcore: el PHY interno de los 57800, 57810, 57811 y 57840. Sus cuatro
//! carriles se reparten entre los puertos, y cada uno sale como SGMII, XFI, SFI
//! (jaulas SFP+), KR (placa) o, de dos en dos, KR2 y DXGXS (20 Gbit/s).

use controlador::Fallo;

use crate::chip::Chip;
use crate::enlace::Enlace;
use crate::hsi as h;
use crate::patillas;
use crate::phy::{Phy, medio, rasgo, sabe, salida_serdes};
use crate::regs as r;

const WC: u32 = r::MDIO_WC_DEVAD;
const AN: u32 = r::MDIO_AN_DEVAD;
const PMA: u32 = r::MDIO_PMA_DEVAD;
/// Veces que se reinicia un carril KR que no engancha.
const REINTENTOS_KR: u8 = 4;
/// Vueltas del repaso periódico que se deja en paz a KR2 tras apagarlo.
const ESPERA_KR2: u8 = 5;

const KR2_ENCENDIDO: [(u32, u32, u32); 15] = [
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL5, 0xa157),
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL7, 0xcbe2),
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL6, 0x7537),
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL9, 0xa157),
    (WC, r::MDIO_WC_REG_CL82_USERB1_RX_CTRL11, 0xcbe2),
    (WC, r::MDIO_WC_REG_CL82_USERB1_RX_CTRL10, 0x7537),
    (WC, r::MDIO_WC_REG_CL73_USERB0_CTRL, 0x000a),
    (WC, r::MDIO_WC_REG_CL73_BAM_CTRL1, 0x6400),
    (WC, r::MDIO_WC_REG_CL73_BAM_CTRL3, 0x0620),
    (WC, r::MDIO_WC_REG_CL73_BAM_CODE_FIELD, 0x0157),
    (WC, r::MDIO_WC_REG_ETA_CL73_OUI1, 0x6464),
    (WC, r::MDIO_WC_REG_ETA_CL73_OUI2, 0x3150),
    (WC, r::MDIO_WC_REG_ETA_CL73_OUI3, 0x3150),
    (WC, r::MDIO_WC_REG_ETA_CL73_LD_BAM_CODE, 0x0157),
    (WC, r::MDIO_WC_REG_ETA_CL73_LD_UD_CODE, 0x0620),
];
const KR2_APAGADO: [(u32, u32, u32); 15] = [
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL5, 0x7690),
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL7, 0xe647),
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL6, 0xc4f0),
    (WC, r::MDIO_WC_REG_CL82_USERB1_TX_CTRL9, 0x7690),
    (WC, r::MDIO_WC_REG_CL82_USERB1_RX_CTRL11, 0xe647),
    (WC, r::MDIO_WC_REG_CL82_USERB1_RX_CTRL10, 0xc4f0),
    (WC, r::MDIO_WC_REG_CL73_USERB0_CTRL, 0x000c),
    (WC, r::MDIO_WC_REG_CL73_BAM_CTRL1, 0x6000),
    (WC, r::MDIO_WC_REG_CL73_BAM_CTRL3, 0x0000),
    (WC, r::MDIO_WC_REG_CL73_BAM_CODE_FIELD, 0x0002),
    (WC, r::MDIO_WC_REG_ETA_CL73_OUI1, 0x0000),
    (WC, r::MDIO_WC_REG_ETA_CL73_OUI2, 0x0af7),
    (WC, r::MDIO_WC_REG_ETA_CL73_OUI3, 0x0af7),
    (WC, r::MDIO_WC_REG_ETA_CL73_LD_BAM_CODE, 0x0002),
    (WC, r::MDIO_WC_REG_ETA_CL73_LD_UD_CODE, 0x0000),
];

fn fuerza(post2: u32, corriente: u32, previo: u32, ifir: u32) -> u32 {
    post2 << r::MDIO_WC_REG_TX0_TX_DRIVER_POST2_COEFF_OFFSET
        | corriente << r::MDIO_WC_REG_TX0_TX_DRIVER_IDRIVER_OFFSET
        | previo << r::MDIO_WC_REG_TX0_TX_DRIVER_IPRE_DRIVER_OFFSET
        | ifir << r::MDIO_WC_REG_TX0_TX_DRIVER_IFIR_OFFSET
}

fn filtro(posterior: u32, principal: u32, previo: u32) -> u32 {
    posterior << r::MDIO_WC_REG_TX_FIR_TAP_POST_TAP_OFFSET
        | principal << r::MDIO_WC_REG_TX_FIR_TAP_MAIN_TAP_OFFSET
        | previo << r::MDIO_WC_REG_TX_FIR_TAP_PRE_TAP_OFFSET
}

/// Una patilla que se puede cruzar en la placa: manda el valor forzado si lo hay.
fn cruce(c: &Chip, forzado: u32, normal: u32) -> u32 {
    let f = c.leer(forzado);
    if f & 1 != 0 { u32::from(f & 2 != 0) } else { u32::from(c.leer(normal) != 0) }
}

pub fn reiniciar_carril(c: &Chip, phy: &Phy, reinicio: bool) {
    let (quitar, poner) = if reinicio { (0, 0xc000) } else { (0xc000, 0) };
    phy.cambiar(c, WC, r::MDIO_WC_REG_DIGITAL5_MISC6, quitar, poner);
    phy.leer(c, WC, r::MDIO_WC_REG_DIGITAL5_MISC6);
}

fn paso_de_ahorro(c: &Chip, phy: &Phy) {
    phy.escribir(c, WC, r::MDIO_WC_REG_EEE_COMBO_CONTROL0, 0x7c);
    phy.cambiar(c, WC, r::MDIO_WC_REG_DIGITAL4_MISC5, 0, 0xc000);
}

impl Enlace {
    /// El carril físico del puerto.
    pub fn carril_wc(&self, c: &Chip) -> u32 {
        let (camino, puerto) = (c.camino(), self.sitio.puerto);
        if c.cuatro_puertos {
            let camino = camino ^ cruce(c, r::MISC_REG_FOUR_PORT_PATH_SWAP_OVWR, r::MISC_REG_FOUR_PORT_PATH_SWAP);
            let puerto = puerto ^ cruce(c, r::MISC_REG_FOUR_PORT_PORT_SWAP_OVWR, r::MISC_REG_FOUR_PORT_PORT_SWAP);
            return puerto << 1 | camino;
        }
        (camino ^ cruce(c, r::MISC_REG_TWO_PORT_PATH_SWAP_OVWR, r::MISC_REG_TWO_PORT_PATH_SWAP)) << 1
    }

    /// Lo que se escribe para que los accesos MDIO vayan a este carril, o a los
    /// dos cuando van en pareja.
    pub fn valor_carril(&self, c: &Chip, phy: &Phy) -> u32 {
        let carril = self.carril_wc(c);
        if phy.tiene(rasgo::DOBLE) { carril >> 1 | 0x200 } else { carril }
    }

    fn elegir_valor(&self, c: &Chip, phy: &Phy, valor: u32) {
        phy.escribir_banco(c, r::MDIO_REG_BANK_AER_BLOCK, r::MDIO_AER_BLOCK_AER_REG, valor);
    }

    fn encender_kr2(&mut self, c: &Chip, phy: &Phy) {
        phy.cambiar(c, WC, r::MDIO_WC_REG_CL49_USERB0_CTRL, 0, 3 << 6);
        phy.escribir_lista(c, &KR2_ENCENDIDO);
        self.atributos |= r::LINK_ATTR_SYNC_KR2_ENABLE;
        self.apuntar_atributos(c);
    }

    fn apagar_kr2(&mut self, c: &Chip, phy: &Phy) {
        phy.escribir_lista(c, &KR2_APAGADO);
        self.atributos &= !r::LINK_ATTR_SYNC_KR2_ENABLE;
        self.apuntar_atributos(c);
        self.v.espera_kr2 = ESPERA_KR2;
    }

    fn renegociar_kr(&self, c: &Chip, phy: &Phy) {
        self.elegir_valor(c, phy, self.carril_wc(c));
        phy.escribir(c, AN, r::MDIO_WC_REG_IEEE0BLK_MIICNTL, 0x1200);
        self.elegir_carril(c, phy);
    }

    /// Quiere 20 Gbit/s por la placa.
    fn quiere_kr2(&self, phy: &Phy) -> bool {
        phy.pedido.velocidad == 20_000
            || phy.pedido.velocidad == 0 && phy.pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_20G)
    }

    /// KR y KR2: negociación de la cláusula 73 con entrenamiento del enlace.
    fn negociar_kr(&mut self, c: &Chip, phy: &Phy) {
        phy.escribir_lista(
            c,
            &[
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X2, 7),
                (PMA, r::MDIO_WC_REG_IEEE0BLK_AUTONEGNP, 0),
                (WC, r::MDIO_WC_REG_RX66_CONTROL, 0x7415),
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_MISC2, 0x6190),
                (AN, r::MDIO_WC_REG_IEEE0BLK_MIICNTL, 0),
                (PMA, r::MDIO_WC_REG_PMD_KR_CONTROL, 2),
                (WC, r::MDIO_WC_REG_CL72_USERB0_CL72_TX_FIR_TAP, 0),
            ],
        );
        phy.cambiar(c, WC, r::MDIO_WC_REG_CL72_USERB0_CL72_MISC1_CONTROL, !0x08ff, 0x3800);
        let mut anuncio = 0;
        let pide = |mbits: u32, bit: u32| {
            self.v.velocidad == mbits || self.v.velocidad == 0 && phy.pedido.anuncia(bit)
        };
        if pide(1000, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G) {
            anuncio |= 1 << 5;
            phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X2, 0, 1);
        }
        if pide(10_000, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G) {
            anuncio |= 1 << 7;
            // Reconoce también a quien va fijo a 10 Gbit/s.
            self.elegir_valor(c, phy, 0);
            phy.escribir(c, AN, r::MDIO_WC_REG_PAR_DET_10G_CTRL, 1);
            self.elegir_carril(c, phy);
        }
        let carril = self.carril_wc(c);
        let salida = fuerza(2, 6, 9, 0);
        phy.escribir(c, WC, r::MDIO_WC_REG_TX0_TX_DRIVER + 0x10 * carril, salida);
        if phy.tiene(rasgo::DOBLE) {
            phy.escribir(c, WC, r::MDIO_WC_REG_TX0_TX_DRIVER + 0x10 * (carril + 1), salida);
        }
        phy.escribir(c, WC, r::MDIO_WC_REG_CL72_USERB0_CL72_OS_DEF_CTRL, 0x3f0);
        phy.escribir(c, WC, r::MDIO_WC_REG_CL72_USERB0_CL72_2P5_DEF_CTRL, 0x3f0);
        phy.escribir(c, AN, r::MDIO_WC_REG_AN_IEEE1BLK_AN_ADVERTISEMENT1, anuncio);
        phy.escribir(
            c,
            AN,
            r::MDIO_WC_REG_AN_IEEE1BLK_AN_ADVERTISEMENT2,
            r::MDIO_WC_REG_AN_IEEE1BLK_AN_ADV2_FEC_ABILITY | r::MDIO_WC_REG_AN_IEEE1BLK_AN_ADV2_FEC_REQ,
        );
        let fabrica = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__default_cfg));
        if fabrica & r::PORT_HW_CFG_ENABLE_BAM_ON_KR_ENABLED != 0 {
            phy.cambiar(c, WC, r::MDIO_WC_REG_DIGITAL6_MP5_NEXTPAGECTRL, 0, 1);
        }
        self.anunciar_pausa(c, phy);
        self.v.reintentos_kr = REINTENTOS_KR;
        phy.cambiar(c, WC, r::MDIO_WC_REG_DIGITAL5_MISC7, 0, 0x100);
        phy.escribir(c, WC, r::MDIO_WC_REG_DIGITAL3_UP1, 0x1f);
        if self.quiere_kr2(phy) {
            self.elegir_valor(c, phy, carril);
            phy.cambiar(c, WC, r::MDIO_WC_REG_RX1_PCI_CTRL + 0x10 * carril, 0, 1 << 11);
            phy.escribir(c, WC, r::MDIO_WC_REG_XGXS_X2_CONTROL3, 7);
            self.elegir_carril(c, phy);
            self.encender_kr2(c, phy);
        } else {
            phy.escribir(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X1, 0x10);
            // La placa puede llevar la pareja de recepción al revés.
            let placa = c.leer(
                self.sitio.shmem + h::shmem_region__dev_info__shared_hw_config__wc_lane_config as u32,
            );
            let volteado = placa & r::SHARED_HW_CFG_RX_LANE0_POL_FLIP_ENABLED << carril != 0;
            phy.cambiar(
                c,
                WC,
                r::MDIO_WC_REG_RX0_PCI_CTRL + (carril << 4),
                3 << 2,
                1 << 11 | if volteado { 3 << 2 } else { 0 },
            );
            self.apagar_kr2(c, phy);
        }
        self.renegociar_kr(c, phy);
    }

    /// 10 Gbit/s fijos por XFI o por SFI, con la fuerza que pide la placa.
    fn poner_10g(&self, c: &Chip, phy: &Phy, xfi: bool) {
        phy.cambiar(c, WC, r::MDIO_WC_REG_DSC2B0_DSC_MISC_CTRL0, 0, 0x8000);
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X3, 0, 1);
        phy.escribir(c, AN, r::MDIO_AN_REG_CTRL, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_FX100_CTRL1, 5, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_FX100_CTRL3, 0, 0x80);
        phy.cambiar(c, WC, r::MDIO_WC_REG_DIGITAL4_MISC3, 0x80, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X1, 0x11, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X2, 1, 6);
        let (modo, tomas, salida) = if xfi {
            (5, filtro(0x08, 0x37, 0), fuerza(0, 2, 3, 0))
        } else {
            let placa = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__sfi_tap_values));
            let campo = |mascara: u32, corrimiento: u32| (placa & mascara) >> corrimiento;
            let igualacion = placa & r::PORT_HW_CFG_TX_EQUALIZATION_MASK;
            let tomas = if igualacion != 0 { igualacion } else { filtro(0x0f, 0x2b, 2) };
            let propios = r::PORT_HW_CFG_TX_DRV_IFIR_MASK
                | r::PORT_HW_CFG_TX_DRV_IPREDRIVER_MASK
                | r::PORT_HW_CFG_TX_DRV_POST2_MASK;
            let (post2, previo, ifir) = if placa & propios != 0 {
                (
                    campo(r::PORT_HW_CFG_TX_DRV_POST2_MASK, r::PORT_HW_CFG_TX_DRV_POST2_SHIFT),
                    campo(r::PORT_HW_CFG_TX_DRV_IPREDRIVER_MASK, r::PORT_HW_CFG_TX_DRV_IPREDRIVER_SHIFT),
                    campo(r::PORT_HW_CFG_TX_DRV_IFIR_MASK, r::PORT_HW_CFG_TX_DRV_IFIR_SHIFT),
                )
            } else {
                (r::DEFAULT_TX_DRV_POST2, r::DEFAULT_TX_DRV_IPRE_DRIVER, r::DEFAULT_TX_DRV_IFIR)
            };
            let corriente = campo(r::PORT_HW_CFG_TX_DRV_BROADCAST_MASK, r::PORT_HW_CFG_TX_DRV_BROADCAST_SHIFT);
            let corriente = if corriente != 0 { corriente } else { r::DEFAULT_TX_DRV_BRDCT };
            (9, tomas, fuerza(post2, corriente, previo, ifir))
        };
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_MISC1, 0x1f, modo);
        let carril = self.carril_wc(c);
        phy.escribir(c, WC, r::MDIO_WC_REG_TX_FIR_TAP, tomas | r::MDIO_WC_REG_TX_FIR_TAP_ENABLE);
        phy.escribir(c, WC, r::MDIO_WC_REG_TX0_TX_DRIVER + 0x10 * carril, salida);
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X1, 0, 0xd);
        phy.cambiar(c, WC, r::MDIO_WC_REG_DIGITAL4_MISC3, 0, 0x8080);
        paso_de_ahorro(c, phy);
        phy.escribir(c, WC, r::MDIO_WC_REG_IEEE0BLK_MIICNTL, 0x100);
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X3, 1, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_DSC2B0_DSC_MISC_CTRL0, 0x8000, 0);
    }

    /// 20 Gbit/s fijos por dos carriles.
    fn poner_20g(&self, c: &Chip, phy: &Phy) {
        phy.escribir_lista(
            c,
            &[
                (WC, r::MDIO_WC_REG_RX0_ANARXCONTROL1G, 0x90),
                (WC, r::MDIO_WC_REG_RX2_ANARXCONTROL1G, 0x90),
                (WC, r::MDIO_WC_REG_RX66_SCW0, 0xe070),
                (WC, r::MDIO_WC_REG_RX66_SCW1, 0xc0d0),
                (WC, r::MDIO_WC_REG_RX66_SCW2, 0xa0b0),
                (WC, r::MDIO_WC_REG_RX66_SCW3, 0x8090),
                (WC, r::MDIO_WC_REG_RX66_SCW0_MASK, 0xf0f0),
                (WC, r::MDIO_WC_REG_RX66_SCW1_MASK, 0xf0f0),
                (WC, r::MDIO_WC_REG_RX66_SCW2_MASK, 0xf0f0),
                (WC, r::MDIO_WC_REG_RX66_SCW3_MASK, 0xf0f0),
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_MISC1, 0x6008),
                (WC, r::MDIO_WC_REG_DIGITAL4_MISC3, 0x8088),
                (WC, r::MDIO_WC_REG_TX_FIR_TAP, filtro(0x12, 0x2d, 0) | r::MDIO_WC_REG_TX_FIR_TAP_ENABLE),
                (WC, r::MDIO_WC_REG_TX0_TX_DRIVER + 0x10 * self.carril_wc(c), fuerza(2, 2, 2, 0)),
            ],
        );
    }

    /// Hasta 1 Gbit/s: SGMII contra un PHY de cobre o 1000BASE-X por fibra.
    fn poner_1g(&self, c: &Chip, phy: &Phy, fibra: bool, negociar: bool) {
        phy.cambiar(c, WC, r::MDIO_WC_REG_RX66_CONTROL, 3 << 13, 0);
        paso_de_ahorro(c, phy);
        let control = r::MDIO_WC_REG_COMBO_IEEE0_MIICTRL;
        if negociar || phy.pedido.velocidad == 0 {
            phy.cambiar(c, WC, control, 0, 0x1000);
        } else {
            let mut poner = match phy.pedido.velocidad {
                10 => 0,
                100 => 0x2000,
                _ => 0x40,
            };
            if phy.pedido.completo {
                poner |= 0x100;
            }
            phy.cambiar(c, WC, control, !0xcebf, poner);
        }
        let uno = r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X1;
        let kx1 = if fibra { 1 } else { phy.leer(c, WC, uno) & 0xff4a };
        phy.escribir(c, WC, uno, kx1);
        // Vacía la cola de envío del SerDes.
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X2, 1 << 2, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X2, 0, 1 << 2);
        phy.escribir(c, WC, uno, kx1 | 0x10);
    }

    fn limpiar_wc(&self, c: &Chip, phy: &Phy) {
        phy.cambiar(c, WC, r::MDIO_WC_REG_RX66_CONTROL, 0, 3 << 13);
        phy.escribir_lista(
            c,
            &[
                (AN, r::MDIO_AN_REG_CTRL, 0),
                (WC, r::MDIO_WC_REG_FX100_CTRL1, 0x014a),
                (WC, r::MDIO_WC_REG_FX100_CTRL3, 0x0800),
                (WC, r::MDIO_WC_REG_DIGITAL4_MISC3, 0x8008),
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X1, 0x0195),
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X2, 0x0007),
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_CONTROL1000X3, 0x0002),
                (WC, r::MDIO_WC_REG_SERDESDIGITAL_MISC1, 0x6000),
                (WC, r::MDIO_WC_REG_TX_FIR_TAP, 0x0000),
                (WC, r::MDIO_WC_REG_IEEE0BLK_MIICNTL, 0x2040),
                (WC, r::MDIO_WC_REG_COMBO_IEEE0_MIICTRL, 0x0140),
                (WC, r::MDIO_WC_REG_TX0_TX_DRIVER + 0x10 * self.carril_wc(c), 0x0990),
            ],
        );
    }

    /// Deja el SerDes a la velocidad del módulo que hay en la jaula.
    pub fn poner_sfi(&self, c: &Chip) {
        let phy = self.phys[0];
        self.limpiar_wc(c, &phy);
        if phy.pedido.velocidad == 10_000 && phy.medio != medio::FIBRA_1G {
            self.poner_10g(c, &phy, false);
        } else {
            self.poner_1g(c, &phy, true, false);
        }
    }

    /// Enciende o apaga el láser de la jaula.
    pub fn laser_e3(&self, c: &Chip, encender: bool) -> Result<(), Fallo> {
        let patilla = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_sfp_ctrl))
            & r::PORT_HW_CFG_E3_TX_LASER_MASK;
        patillas::poner_de_placa(c, patilla, !encender)?;
        // Las jaulas de 20 Gbit/s llevan un láser por carril.
        if self.phys[0].pedido.anuncia(r::PORT_HW_CFG_SPEED_CAPABILITY_D0_20G) && patilla != r::PIN_CFG_NA {
            patillas::poner_de_placa(c, patilla + 3, !encender)?;
        }
        Ok(())
    }

    /// Pone el Warpcore a la velocidad y con la salida que tocan.
    pub fn iniciar_warpcore(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let phy = self.phys[0];
        let salida = salida_serdes(c, &self.sitio);
        self.elegir_carril(c, &phy);
        reiniciar_carril(c, &phy, true);
        self.v.xgxs = true;
        if salida == r::PORT_HW_CFG_NET_SERDES_IF_SGMII || matches!(phy.pedido.velocidad, 100 | 10) {
            self.v.sgmii = true;
            self.limpiar_wc(c, &phy);
            self.poner_1g(c, &phy, false, true);
            reiniciar_carril(c, &phy, false);
            return Ok(());
        }
        match salida {
            r::PORT_HW_CFG_NET_SERDES_IF_KR | r::PORT_HW_CFG_NET_SERDES_IF_KR2 => self.negociar_kr(c, &phy),
            r::PORT_HW_CFG_NET_SERDES_IF_XFI => {
                self.limpiar_wc(c, &phy);
                if self.v.velocidad == 10_000 {
                    self.poner_10g(c, &phy, true);
                } else {
                    self.poner_1g(c, &phy, self.directo(), false);
                }
            }
            r::PORT_HW_CFG_NET_SERDES_IF_SFI => {
                let listo =
                    if self.modulo_puesto(c) { self.reconocer_modulo(c, 0) } else { self.laser_e3(c, true) };
                self.anotar_si_falla(listo);
                self.poner_sfi(c);
            }
            r::PORT_HW_CFG_NET_SERDES_IF_DXGXS => {
                if self.v.velocidad != 20_000 {
                    return Err(Fallo::no_soportado("esta salida de dos carriles solo va a 20 Gbit/s"));
                }
                self.poner_20g(c, &phy);
                let listo = self.reconocer_modulo(c, 0);
                self.anotar_si_falla(listo);
            }
            otra => {
                return Err(Fallo::no_soportado(&alloc::format!("la salida {:#x} del SerDes", otra)));
            }
        }
        reiniciar_carril(c, &phy, false);
        Ok(())
    }

    pub fn estado_warpcore(&mut self, c: &Chip) {
        let phy = self.phys[0];
        let carril = self.carril_wc(c);
        let arriba;
        if phy.pedido.velocidad > 10_000 && phy.sabe & sabe::G20_MLD2 != 0 {
            arriba = phy.leer_dos(c, WC, 1).1 & 1 << 2 != 0;
            if arriba {
                self.flujo_externo(c, &phy);
            }
        } else {
            let gp = phy.leer(c, WC, r::MDIO_WC_REG_GP2_STATUS_GP_2_1);
            let mut hay = (gp >> 8 | gp >> 12 | gp) & 1 << carril != 0;
            if phy.sabe & sabe::G20_KR2 != 0 {
                hay |= phy.leer_dos(c, AN, r::MDIO_AN_REG_STATUS).1 & 1 << 2 != 0;
            }
            arriba = hay;
            if arriba && self.directo() {
                if phy.pedido.velocidad == 0 {
                    if phy.leer(c, WC, r::MDIO_WC_REG_GP2_STATUS_GP_2_4) & (1 << 12) << carril != 0 {
                        self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE;
                    }
                    if phy.leer(c, WC, r::MDIO_WC_REG_PAR_DET_10G_STATUS) & 1 << 15 != 0 {
                        self.v.estado |= r::LINK_STATUS_PARALLEL_DETECTION_USED;
                    }
                }
                self.flujo_externo(c, &phy);
                self.v.completo = true;
            }
        }
        if self.v.estado & r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE != 0 && self.directo() {
            let placa = phy.leer(c, AN, r::MDIO_AN_REG_LP_AUTO_NEG2);
            let mas = phy.leer(c, WC, r::MDIO_WC_REG_DIGITAL3_LP_UP1);
            self.anotar_otro_extremo(placa, mas);
        }
        let en = if carril < 2 { r::MDIO_WC_REG_GP2_STATUS_GP_2_2 } else { r::MDIO_WC_REG_GP2_STATUS_GP_2_3 };
        let mut clase = phy.leer(c, WC, en);
        if carril & 1 == 0 {
            clase <<= 8;
        }
        self.anotar_velocidad(&phy, arriba, clase & 0x3f00, true);
        if !arriba && phy.medio == medio::PLACA && !phy.tiene(rasgo::DOBLE) {
            self.v.reintentos_kr = REINTENTOS_KR;
        }
    }

    pub fn apagar_warpcore(&self, c: &Chip) -> Result<(), Fallo> {
        let phy = self.phys[0];
        self.laser_e3(c, false)?;
        self.relojes_mdio(c);
        self.elegir_carril(c, &phy);
        reiniciar_carril(c, &phy, true);
        phy.cambiar(c, WC, r::MDIO_WC_REG_COMBO_IEEE0_MIICTRL, 0x4000, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_IEEE0BLK_MIICNTL, 1, 0);
        // Lo que sigue es de todo el bloque, no de un carril.
        self.elegir_valor(c, &phy, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_XGXSBLK0_XGXSCONTROL, 0x10, 0);
        phy.cambiar(c, WC, r::MDIO_WC_REG_XGXSBLK1_LANECTRL2, 0xff, 0);
        let carril = self.carril_wc(c);
        let doble = phy.tiene(rasgo::DOBLE);
        let bits = 0x11 << carril | if doble { 0x22 << carril } else { 0 };
        phy.cambiar(c, WC, r::MDIO_WC_REG_XGXSBLK1_LANECTRL0, 0, bits);
        let quitar = if doble { 0x0f0f } else { 0x0303 };
        let poner = if doble { 0x0505 } else { 0x0101 };
        phy.cambiar(c, WC, r::MDIO_WC_REG_XGXSBLK1_LANECTRL1, quitar << (carril << 1), poner << (carril << 1));
        self.elegir_carril(c, &phy);
        Ok(())
    }

    fn hay_senal(&self, c: &Chip, phy: &Phy) -> bool {
        phy.leer(c, WC, r::MDIO_WC_REG_GP2_STATUS_GP_2_0) >> (8 + self.carril_wc(c)) & 1 != 0
    }

    /// Cambia entre KR2 y KR según lo que anuncie el otro extremo: con KR2
    /// encendido, uno que solo hace KR no engancha.
    fn repasar_kr2(&mut self, c: &Chip, phy: &Phy) {
        if self.v.espera_kr2 > 0 {
            self.v.espera_kr2 -= 1;
            return;
        }
        let encendido = self.atributos & r::LINK_ATTR_SYNC_KR2_ENABLE != 0;
        let (mut base, mut siguiente) = (0, 0);
        if self.hay_senal(c, phy) {
            self.elegir_valor(c, phy, self.carril_wc(c));
            base = phy.leer(c, AN, r::MDIO_AN_REG_LP_AUTO_NEG);
            siguiente = phy.leer(c, AN, r::MDIO_AN_REG_LP_AUTO_NEG2);
            self.elegir_carril(c, phy);
        }
        let sin_kr2 = base != 0 && (base & 0x8000 == 0 || siguiente & 0xe0 == 0x20);
        if sin_kr2 == !encendido {
            return;
        }
        if sin_kr2 { self.apagar_kr2(c, phy) } else { self.encender_kr2(c, phy) }
        self.renegociar_kr(c, phy);
    }

    /// Un carril KR que no engancha se reinicia unas pocas veces, una sí y otra
    /// no de las vueltas del repaso.
    fn insistir_kr(&mut self, c: &Chip, phy: &Phy) {
        self.v.turno_kr = !self.v.turno_kr;
        if !self.v.turno_kr || salida_serdes(c, &self.sitio) != r::PORT_HW_CFG_NET_SERDES_IF_KR {
            return;
        }
        let carril = self.carril_wc(c);
        let estado = phy.leer(c, WC, r::MDIO_WC_REG_GP2_STATUS_GP_2_1);
        if (estado >> 8 | estado >> 12) >> carril & 1 != 0 {
            self.v.reintentos_kr = 0;
            return;
        }
        reiniciar_carril(c, phy, true);
        reiniciar_carril(c, phy, false);
        phy.escribir(c, AN, r::MDIO_WC_REG_IEEE0BLK_MIICNTL, 0x1200);
        self.v.reintentos_kr = self.v.reintentos_kr.saturating_sub(1);
    }

    /// Lo del Warpcore que se repasa cada segundo.
    pub fn repasar_warpcore(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let phy = self.phys[0];
        self.elegir_carril(c, &phy);
        if self.quiere_kr2(&phy) {
            self.repasar_kr2(c, &phy);
        }
        self.vigilar_corriente(c)?;
        if self.v.reintentos_kr != 0 {
            self.insistir_kr(c, &phy);
        }
        if salida_serdes(c, &self.sitio) == r::PORT_HW_CFG_NET_SERDES_IF_SFI {
            self.vigilar_laser(c)?;
        }
        Ok(())
    }
}
