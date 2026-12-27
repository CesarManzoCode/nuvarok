//! Los PHY externos de las placas de fibra y de placa trasera: BCM8073 (KR y
//! KX), BCM8705 (XFP), BCM8706, BCM8726 y BCM8722/8727 (SFP+). Llevan su propio
//! firmware en una memoria al lado, y avisan de los cambios por LASI.

use alloc::string::String;

use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::enlace::{Enlace, Luz};
use crate::hsi as h;
use crate::patillas::{self, Nivel};
use crate::phy::{Modelo, Phy, Sitio, flujo, medio, rasgo, reloj_mdio};
use crate::regs as r;

const PMA: u32 = r::MDIO_PMA_DEVAD;
const PCS: u32 = r::MDIO_PCS_DEVAD;
const AN: u32 = r::MDIO_AN_DEVAD;
const XS: u32 = r::MDIO_XS_DEVAD;
const G1: u32 = r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G;
const G10: u32 = r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G;

/// Pulsa el reinicio de los PHY externos de un puerto.
pub fn reiniciar_externo(c: &Chip, puerto: u32) -> Result<(), Fallo> {
    patillas::poner(c, r::MISC_REGISTERS_GPIO_1, Nivel::Bajo, puerto)?;
    espera::pausa_ms(1);
    patillas::poner(c, r::MISC_REGISTERS_GPIO_1, Nivel::Alto, puerto)
}

/// Espera a que el PHY termine su reinicio.
pub fn esperar_reinicio(c: &Chip, phy: &Phy) -> Result<(), Fallo> {
    espera::exigir(&alloc::format!("reiniciar el PHY {}", phy.modelo.nombre()), 2_000_000, || {
        let v = if phy.modelo == Modelo::B54618 {
            phy.leer22(c, r::MDIO_PMA_REG_CTRL)
        } else {
            phy.leer(c, PMA, r::MDIO_PMA_REG_CTRL)
        };
        v & 1 << 15 == 0
    })
}

fn apuntar_rom(c: &Chip, phy: &Phy) {
    let version = phy.leer(c, PMA, r::MDIO_PMA_REG_ROM_VER1) << 16 | phy.leer(c, PMA, r::MDIO_PMA_REG_ROM_VER2);
    phy.apuntar_version(c, version);
}

/// Hace que el 8073 o el 8727 cargue su firmware de la memoria de al lado.
fn arrancar_rom(c: &Chip, phy: &Phy) -> Result<(), Fallo> {
    let control = r::MDIO_PMA_REG_GEN_CTRL;
    phy.escribir_lista(
        c,
        &[
            (PMA, control, 0x0001),
            (PMA, control, 0x008c),
            (PMA, r::MDIO_PMA_REG_MISC_CTRL1, 1),
            (PMA, control, r::MDIO_PMA_REG_GEN_CTRL_ROM_MICRO_RESET),
            (PMA, control, r::MDIO_PMA_REG_GEN_CTRL_ROM_RESET_INTERNAL_MP),
        ],
    );
    espera::pausa_ms(100);
    let cargado = espera::hasta(1_000_000, || {
        let version = phy.leer(c, PMA, r::MDIO_PMA_REG_ROM_VER1);
        let mensaje = phy.leer(c, PMA, r::MDIO_PMA_REG_M8051_MSGOUT_REG);
        version != 0 && version != 0x4321 && (mensaje & 0xff == 3 || phy.modelo != Modelo::B8073)
    });
    phy.escribir(c, PMA, r::MDIO_PMA_REG_MISC_CTRL1, 0);
    apuntar_rom(c, phy);
    if cargado {
        Ok(())
    } else {
        Err(Fallo::plazo(&alloc::format!("que el PHY {} cargue su firmware", phy.modelo.nombre())))
    }
}

/// Deja de avisar por una falla de envío que ya está presente, para que no
/// tape los demás avisos.
fn callar_falla(c: &Chip, phy: &Phy) {
    let (_, estado) = phy.leer_dos(c, PMA, r::MDIO_PMA_LASI_TXSTAT);
    phy.cambiar(c, PMA, r::MDIO_PMA_LASI_TXCTRL, 1, u32::from(estado & 1 == 0));
}

/// El 8073 de la primera revisión con cierto firmware necesita ajustar su
/// recepción.
fn ajuste_8073(c: &Chip, phy: &Phy) -> bool {
    phy.leer(c, PMA, r::MDIO_PMA_REG_8073_CHIP_REV) == 1 && phy.leer(c, PMA, r::MDIO_PMA_REG_ROM_VER2) == 0x102
}

/// El 8073 de la revisión 0 tarda en alinear los carriles por debajo de
/// 10 Gbit/s: hasta entonces no hay enlace.
fn alineado_8073(c: &Chip, phy: &Phy) -> bool {
    if phy.leer(c, PMA, r::MDIO_PMA_REG_8073_CHIP_REV) > 0 {
        return true;
    }
    let mut v = 0;
    espera::hasta(3_000_000, || {
        v = phy.leer(c, PMA, r::MDIO_PMA_REG_8073_SPEED_LINK_STATUS);
        v & 1 << 14 == 0 || v & 1 << 13 == 0 || v & 1 << 15 == 0
    });
    if v & 1 << 14 == 0 || v & 1 << 13 == 0 {
        return true;
    }
    v & 1 << 15 == 0 && espera::hasta(3_000_000, || phy.leer(c, PMA, r::MDIO_PMA_REG_8073_XAUI_WA) & 1 << 15 != 0)
}

impl Enlace {
    fn puerto_externo(&self, c: &Chip) -> u32 {
        if c.generacion == Generacion::E2 { c.camino() } else { self.sitio.puerto }
    }

    fn laser_por_patilla0(&self, c: &Chip) -> bool {
        let v = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__sfp_ctrl));
        v & r::PORT_HW_CFG_TX_LASER_MASK == r::PORT_HW_CFG_TX_LASER_GPIO0
    }

    /// Solo se anuncia 1 Gbit/s.
    fn solo_1g(&self, phy: &Phy) -> bool {
        phy.pedido.velocidad == 0 && phy.pedido.anuncia(G1) && !phy.pedido.anuncia(G10)
    }

    pub fn iniciar_8073(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        let puerto = self.puerto_externo(c);
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Alto, puerto)?;
        patillas::poner(c, r::MISC_REGISTERS_GPIO_1, Nivel::Alto, puerto)?;
        phy.escribir(c, PMA, r::MDIO_PMA_LASI_RXCTRL, 1 << 2);
        phy.escribir(c, PMA, r::MDIO_PMA_LASI_CTRL, 4);

        self.v.anuncio = self.anuncio_ieee(&phy);
        let pausa = r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_BOTH;
        phy.cambiar(c, AN, r::MDIO_AN_REG_CL37_FC_LD, pausa, self.v.anuncio & pausa);
        espera::pausa_ms(500);
        phy.leer(c, PMA, r::MDIO_PMA_REG_M8051_MSGOUT_REG);
        phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
        if self.carriles & r::PORT_HW_CFG_SWAP_PHY_POLARITY_ENABLED != 0 {
            phy.cambiar(c, PMA, r::MDIO_PMA_REG_8073_OPT_DIGITAL_CTRL, 0, 3 << 9);
        }
        let fabrica = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__default_cfg));
        if fabrica & r::PORT_HW_CFG_ENABLE_BAM_ON_KR_ENABLED != 0 {
            phy.cambiar(c, AN, r::MDIO_AN_REG_8073_BAM, 0, 1);
        }
        phy.escribir(c, PMA, r::MDIO_PMA_REG_BCM_CTRL, 2);

        let g2_5 = r::PORT_HW_CFG_SPEED_CAPABILITY_D0_2_5G;
        let anuncio = match phy.pedido.velocidad {
            10_000 => 1 << 7,
            0 => {
                u32::from(phy.pedido.anuncia(G10)) << 7 | u32::from(phy.pedido.anuncia(G1 | g2_5)) << 5
            }
            _ => 1 << 5,
        };
        phy.escribir(c, AN, r::MDIO_AN_REG_ADV, anuncio);
        let quiere_2_5 =
            phy.pedido.velocidad == 2500 || phy.pedido.velocidad == 0 && phy.pedido.anuncia(g2_5);
        let puede_2_5 = quiere_2_5 && phy.leer(c, PMA, r::MDIO_PMA_REG_8073_CHIP_REV) > 0;
        phy.cambiar(c, AN, r::MDIO_AN_REG_8073_2_5G, 1, u32::from(puede_2_5));
        phy.cambiar(c, AN, r::MDIO_AN_REG_CL37_FC_LD, 0, if phy.pedido.completo { 0x20 } else { 0x40 });
        phy.escribir(c, AN, r::MDIO_AN_REG_CL37_AN, 0x1000);
        if ajuste_8073(c, &phy) {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_EDC_FFE_MAIN, 0xfb0c);
        }
        // Se piden correcciones de errores en KR.
        phy.cambiar(c, AN, r::MDIO_AN_REG_ADV2, 0, 1 << 15);
        self.anunciar_pausa(c, &phy);
        espera::pausa_ms(500);
        phy.escribir(c, AN, r::MDIO_AN_REG_CTRL, 0x1200);
        Ok(())
    }

    pub fn estado_8073(&mut self, c: &Chip, i: usize) -> bool {
        let phy = self.phys[i];
        // Leer los avisos los da por vistos.
        phy.leer(c, PMA, r::MDIO_PMA_LASI_STAT);
        phy.leer_dos(c, PCS, r::MDIO_PCS_REG_STATUS);
        phy.leer(c, PMA, r::MDIO_PMA_REG_M8051_MSGOUT_REG);
        phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
        phy.leer(c, PCS, r::MDIO_PCS_REG_STATUS);
        let (_, estado) = phy.leer_dos(c, PMA, r::MDIO_PMA_REG_STATUS);
        if estado & 4 != 0 && phy.pedido.velocidad != 10_000 && !alineado_8073(c, &phy) {
            return false;
        }
        let (_, de_1g) = phy.leer_dos(c, AN, r::MDIO_AN_REG_LINK_STATUS);
        let (_, estado) = phy.leer_dos(c, PMA, r::MDIO_PMA_REG_STATUS);
        if (estado & 4 != 0 || de_1g & 2 != 0) && ajuste_8073(c, &phy) {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_PLL_BANDWIDTH, 0x26bc);
            phy.escribir(c, PMA, r::MDIO_PMA_REG_CDR_BANDWIDTH, 0x0333);
        }
        let v = phy.leer(c, PMA, r::MDIO_PMA_REG_8073_SPEED_LINK_STATUS);
        self.v.velocidad = if v & 1 << 2 != 0 && v & 1 << 15 == 0 {
            10_000
        } else if v & 1 << 1 != 0 && v & 1 << 14 == 0 {
            2500
        } else if v & 1 != 0 && v & 1 << 13 == 0 {
            1000
        } else {
            0
        };
        let arriba = self.v.velocidad != 0;
        if arriba {
            if self.carriles & r::PORT_HW_CFG_SWAP_PHY_POLARITY_ENABLED != 0 {
                let poner = if self.v.velocidad == 1000 { 1 << 3 } else { 0 };
                phy.cambiar(c, XS, r::MDIO_XS_REG_8073_RX_CTRL_PCIE, 1 << 3, poner);
            }
            self.negociacion_externa(c, &phy);
            let negociado = self.flujo_externo(c, &phy);
            if negociado && self.v.flujo == flujo::NINGUNO {
                // Lo acordado puede ir por la cláusula 37.
                let mascara = r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_BOTH;
                let mia = phy.leer(c, AN, r::MDIO_AN_REG_CL37_FC_LD) & mascara;
                let suya = phy.leer(c, AN, r::MDIO_AN_REG_CL37_FC_LP) & mascara;
                self.resolver_pausa(mia >> 5 | suya >> 7);
            }
            self.v.completo = true;
        }
        if self.v.estado & r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE != 0 {
            let otro = phy.leer(c, AN, r::MDIO_AN_REG_LP_AUTO_NEG2);
            if otro & 1 << 5 != 0 {
                self.v.estado |= r::LINK_STATUS_LINK_PARTNER_1000TFD_CAPABLE;
            }
            if otro & 1 << 7 != 0 {
                self.v.estado |= r::LINK_STATUS_LINK_PARTNER_10GXFD_CAPABLE;
            }
        }
        arriba
    }

    pub fn iniciar_8705(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Alto, self.sitio.puerto)?;
        reiniciar_externo(c, self.sitio.puerto)?;
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 0xa040);
        esperar_reinicio(c, &phy)?;
        phy.escribir(c, PMA, r::MDIO_PMA_REG_MISC_CTRL, 0x8288);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_PHY_IDENTIFIER, 0x7fbf);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CMU_PLL_BYPASS, 0x0100);
        phy.escribir(c, r::MDIO_WIS_DEVAD, r::MDIO_WIS_REG_LASI_CNTL, 1);
        Ok(())
    }

    pub fn estado_8705(&mut self, c: &Chip, i: usize) -> bool {
        let phy = self.phys[i];
        phy.leer_dos(c, r::MDIO_WIS_DEVAD, r::MDIO_WIS_REG_LASI_STATUS);
        let senal = phy.leer(c, PMA, r::MDIO_PMA_REG_RX_SD);
        // El estado de los carriles; la hoja de datos no le da nombre.
        let (_, v) = phy.leer_dos(c, PMA, 0xc809);
        let arriba = senal & 1 != 0 && v & 1 << 9 != 0 && v & 1 << 8 == 0;
        if arriba {
            self.v.velocidad = 10_000;
            self.flujo_externo(c, &phy);
        }
        arriba
    }

    pub fn iniciar_8706(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Alto, self.sitio.puerto)?;
        reiniciar_externo(c, self.sitio.puerto)?;
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 0xa040);
        esperar_reinicio(c, &phy)?;
        if !espera::hasta(2_000_000, || phy.leer(c, PMA, r::MDIO_PMA_REG_ROM_VER1) != 0) {
            self.anotar(String::from("el PHY BCM8706 no dice qué firmware cargó"));
        }
        if self.previos_propios {
            let paso = r::MDIO_XS_8706_REG_BANK_RX1 - r::MDIO_XS_8706_REG_BANK_RX0;
            for (n, v) in phy.previo_rx.iter().enumerate() {
                phy.cambiar(c, XS, r::MDIO_XS_8706_REG_BANK_RX0 + paso * n as u32, 7, v & 7);
            }
        }
        if phy.pedido.velocidad == 10_000 {
            phy.escribir_lista(
                c,
                &[
                    (PMA, r::MDIO_PMA_REG_DIGITAL_CTRL, 0x400),
                    (PMA, r::MDIO_PMA_LASI_TXCTRL, 0),
                    (PMA, r::MDIO_PMA_LASI_CTRL, 3),
                ],
            );
        } else {
            phy.escribir_lista(
                c,
                &[
                    (AN, r::MDIO_AN_REG_CL37_CL73, 0x040c),
                    (AN, r::MDIO_AN_REG_CL37_FC_LP, 0x0020),
                    (AN, r::MDIO_AN_REG_CL37_AN, 0x1000),
                    (AN, r::MDIO_AN_REG_ADV, 1 << 5),
                    (AN, r::MDIO_AN_REG_CTRL, 0x1200),
                    (PMA, r::MDIO_PMA_LASI_RXCTRL, 0x0400),
                    (PMA, r::MDIO_PMA_LASI_CTRL, 4),
                ],
            );
        }
        apuntar_rom(c, &phy);
        if self.laser_por_patilla0(c) {
            phy.cambiar(c, PMA, r::MDIO_PMA_REG_DIGITAL_CTRL, 0, 1);
        }
        Ok(())
    }

    pub fn estado_8706(&mut self, c: &Chip, i: usize) -> bool {
        let phy = self.phys[i];
        phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
        callar_falla(c, &phy);
        phy.leer_dos(c, PMA, r::MDIO_PMA_LASI_STAT);
        let senal = phy.leer(c, PMA, r::MDIO_PMA_REG_RX_SD);
        let pcs = phy.leer(c, PCS, r::MDIO_PCS_REG_STATUS);
        let (_, de_1g) = phy.leer_dos(c, AN, r::MDIO_AN_REG_LINK_STATUS);
        let arriba = senal & pcs & 1 != 0 || de_1g & 2 != 0;
        if !arriba {
            return false;
        }
        self.v.velocidad = if de_1g & 2 != 0 { 1000 } else { 10_000 };
        self.flujo_externo(c, &phy);
        self.v.completo = true;
        if self.v.velocidad == 10_000 && phy.leer_dos(c, PMA, r::MDIO_PMA_LASI_TXSTAT).1 & 1 != 0 {
            self.v.falla = true;
        }
        // En el 8726 este bit dice que el láser está apagado.
        if phy.modelo == Modelo::B8726 && phy.leer(c, PMA, r::MDIO_PMA_REG_PHY_IDENTIFIER) & 1 << 15 != 0 {
            self.v.velocidad = 0;
            return false;
        }
        true
    }

    pub fn iniciar_8726(&mut self, c: &mut Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 1 << 15);
        esperar_reinicio(c, &phy)?;
        // Carga su firmware de la memoria de al lado.
        espera::pausa_ms(100);
        phy.escribir_lista(
            c,
            &[
                (PMA, r::MDIO_PMA_REG_GEN_CTRL, 0x018b),
                (PMA, r::MDIO_PMA_REG_GEN_CTRL, r::MDIO_PMA_REG_GEN_CTRL_ROM_MICRO_RESET),
                (PMA, r::MDIO_PMA_REG_MISC_CTRL1, 1),
                (PMA, r::MDIO_PMA_REG_GEN_CTRL, r::MDIO_PMA_REG_GEN_CTRL_ROM_RESET_INTERNAL_MP),
            ],
        );
        espera::pausa_ms(150);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_MISC_CTRL1, 0);
        espera::pausa_ms(200);
        apuntar_rom(c, &phy);
        let listo = self.reconocer_modulo(c, i);
        self.anotar_si_falla(listo);
        // El módulo puede haber cambiado la velocidad.
        let phy = self.phys[i];
        if phy.pedido.velocidad == 1000 {
            phy.escribir_lista(
                c,
                &[
                    (PMA, r::MDIO_PMA_REG_CTRL, 0x40),
                    (PMA, r::MDIO_PMA_REG_10G_CTRL2, 0xd),
                    (PMA, r::MDIO_PMA_LASI_CTRL, 5),
                    (PMA, r::MDIO_PMA_LASI_RXCTRL, 0x400),
                ],
            );
        } else if self.solo_1g(&phy) {
            self.anunciar_pausa(c, &phy);
            phy.escribir_lista(
                c,
                &[
                    (AN, r::MDIO_AN_REG_ADV, 0x20),
                    (AN, r::MDIO_AN_REG_CL37_CL73, 0x040c),
                    (AN, r::MDIO_AN_REG_CL37_FC_LD, 0x0020),
                    (AN, r::MDIO_AN_REG_CL37_AN, 0x1000),
                    (AN, r::MDIO_AN_REG_CTRL, 0x1200),
                    (PMA, r::MDIO_PMA_LASI_CTRL, 4),
                    (PMA, r::MDIO_PMA_LASI_RXCTRL, 0x400),
                ],
            );
        } else {
            phy.escribir(c, PMA, r::MDIO_PMA_LASI_CTRL, 1);
        }
        if self.previos_propios {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_8726_TX_CTRL1, phy.previo_tx[0]);
            phy.escribir(c, PMA, r::MDIO_PMA_REG_8726_TX_CTRL2, phy.previo_tx[1]);
        }
        Ok(())
    }

    /// Los avisos del 8727 y quién mueve la alimentación del módulo.
    fn avisos_8727(&self, c: &Chip, phy: &Phy) {
        phy.escribir(c, PMA, r::MDIO_PMA_LASI_RXCTRL, 1 << 2 | 1 << 5);
        phy.escribir(c, PMA, r::MDIO_PMA_LASI_TXCTRL, 0);
        phy.escribir(c, PMA, r::MDIO_PMA_LASI_CTRL, 6);
        let (quitar, poner) = if phy.tiene(rasgo::SIN_SOBRECORRIENTE) { (0, 3 << 5) } else { (0x70, 0) };
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_8727_PCS_OPT_CTRL, quitar, poner | 1 << 12);
    }

    fn velocidad_8727(&self, c: &Chip, phy: &Phy) {
        if phy.pedido.velocidad == 1000 || phy.medio == medio::FIBRA_1G {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 0x40);
            phy.escribir(c, PMA, r::MDIO_PMA_REG_10G_CTRL2, 0xd);
            phy.leer(c, PMA, r::MDIO_PMA_REG_10G_CTRL2);
            if self.cuantos == 3 {
                // Con dos medios, el envío queda apagado hasta que haya enlace.
                phy.cambiar(c, PMA, r::MDIO_PMA_REG_8727_PCS_GP, 0, 3 << 10);
            }
        } else if self.solo_1g(phy) {
            phy.escribir(c, AN, r::MDIO_AN_REG_8727_MISC_CTRL, 0);
            phy.escribir(c, AN, r::MDIO_AN_REG_CL37_AN, 0x1300);
        } else {
            phy.escribir_lista(
                c,
                &[
                    (AN, r::MDIO_AN_REG_8727_MISC_CTRL, 0x0020),
                    (AN, r::MDIO_AN_REG_CL37_AN, 0x0100),
                    (PMA, r::MDIO_PMA_REG_CTRL, 0x2040),
                    (PMA, r::MDIO_PMA_REG_10G_CTRL2, 0x0008),
                ],
            );
        }
    }

    /// Los bits con que el 8727 avisa que se puso o quitó un módulo.
    fn vigilancia_8727(phy: &Phy) -> u32 {
        1 << 8 | if phy.tiene(rasgo::SIN_SOBRECORRIENTE) { 0 } else { 1 << 9 }
    }

    pub fn iniciar_8727(&mut self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        esperar_reinicio(c, &phy)?;
        self.avisos_8727(c, &phy);
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_PHY_IDENTIFIER, Self::vigilancia_8727(&phy), 0);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_TX_DISABLE, 0);
        self.alimentar_modulo(c, i, true)?;
        phy.leer(c, PMA, r::MDIO_PMA_REG_M8051_MSGOUT_REG);
        phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
        self.velocidad_8727(c, &phy);
        if self.previos_propios {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_8727_TX_CTRL1, phy.previo_tx[0]);
            phy.escribir(c, PMA, r::MDIO_PMA_REG_8727_TX_CTRL2, phy.previo_tx[1]);
        }
        if self.laser_por_patilla0(c) {
            phy.cambiar(c, PMA, r::MDIO_PMA_REG_8727_OPT_CFG_REG, 0x10, 0x1000);
            phy.cambiar(c, PMA, r::MDIO_PMA_REG_PHY_IDENTIFIER, 0x8000, 0);
        }
        Ok(())
    }

    /// Se puso o se quitó el módulo del 8727.
    fn modulo_8727(&mut self, c: &mut Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        let vigilancia = Self::vigilancia_8727(&phy);
        let en = r::MDIO_PMA_REG_PHY_IDENTIFIER;
        if phy.leer(c, PMA, en) & 1 << 8 != 0 {
            self.phys[i].medio = medio::NADA;
            self.anotar(String::from("se quitó el módulo SFP"));
            phy.cambiar(c, PMA, en, vigilancia, 0);
            phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
            return Ok(());
        }
        phy.cambiar(c, PMA, en, 0, vigilancia);
        phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
        self.esperar_modulo(c, i)?;
        self.reconocer_modulo(c, i)?;
        let phy = self.phys[i];
        self.velocidad_8727(c, &phy);
        Ok(())
    }

    pub fn estado_8727(&mut self, c: &mut Chip, i: usize) -> bool {
        let phy = self.phys[i];
        if phy.leer(c, PMA, r::MDIO_PMA_LASI_CTRL) == 0 {
            return false;
        }
        let avisos = phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
        self.v.velocidad = 0;
        callar_falla(c, &phy);
        phy.leer(c, PMA, r::MDIO_PMA_LASI_STAT);
        phy.leer(c, PMA, r::MDIO_PMA_REG_M8051_MSGOUT_REG);
        let modulo = avisos & 1 << 5 != 0;
        if !modulo
            && !phy.tiene(rasgo::SIN_SOBRECORRIENTE)
            && phy.leer(c, PMA, r::MDIO_PMA_REG_8727_GPIO_CTRL) & 1 << 8 == 0
        {
            self.anotar(String::from(
                "el módulo SFP pide demasiada corriente y se le cortó: quítelo y revíselo antes de volver a ponerlo",
            ));
            // Queda atento solo a que lo quiten.
            phy.escribir(c, PMA, r::MDIO_PMA_LASI_RXCTRL, 1 << 5);
            phy.cambiar(c, PMA, r::MDIO_PMA_REG_PHY_IDENTIFIER, 0, 1 << 8);
            phy.leer(c, PMA, r::MDIO_PMA_LASI_RXSTAT);
            let listo = self.alimentar_modulo(c, i, false);
            self.anotar_si_falla(listo);
            return false;
        }
        if modulo {
            let listo = self.modulo_8727(c, i);
            self.anotar_si_falla(listo);
            phy.escribir(c, PMA, r::MDIO_PMA_LASI_RXCTRL, 1 << 5 | 1 << 2);
        }
        let phy = self.phys[i];
        if phy.tiene(rasgo::MODULO_NO_APROBADO) {
            return false;
        }
        let listo = self.laser(c, i, true);
        self.anotar_si_falla(listo);
        let v = phy.leer(c, PMA, r::MDIO_PMA_REG_8073_SPEED_LINK_STATUS);
        self.v.velocidad = if v & 1 << 2 != 0 && v & 1 << 15 == 0 {
            10_000
        } else if v & 1 != 0 && v & 1 << 13 == 0 {
            1000
        } else {
            0
        };
        let arriba = self.v.velocidad != 0;
        if self.v.velocidad == 10_000 && phy.leer_dos(c, PMA, r::MDIO_PMA_LASI_TXSTAT).1 & 1 != 0 {
            self.v.falla = true;
        }
        if arriba {
            self.flujo_externo(c, &phy);
            self.v.completo = true;
        }
        if self.cuantos == 3 && phy.pedido.velocidad == 1000 {
            let (quitar, poner) = if arriba { (3 << 10, 0) } else { (0, 3 << 10) };
            phy.cambiar(c, PMA, r::MDIO_PMA_REG_8727_PCS_GP, quitar, poner);
        }
        arriba
    }

    pub fn luces_8727(&self, c: &Chip, phy: &Phy, luz: Luz) {
        // Con detección de sobrecorriente, esas patillas son para otra cosa.
        if !phy.tiene(rasgo::SIN_SOBRECORRIENTE) {
            return;
        }
        let (modo, patillas) = match luz {
            Luz::Apagada => (0, 3),
            Luz::Normal => (0x60, 0x11),
        };
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_8727_PCS_OPT_CTRL, 0x70, modo);
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_8727_GPIO_CTRL, 0x1f, patillas);
    }

    pub fn apagar_optico(&self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let phy = self.phys[i];
        match phy.modelo {
            Modelo::B8073 => patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Bajo, self.puerto_externo(c)),
            Modelo::B8726 => {
                phy.escribir(c, PMA, r::MDIO_PMA_REG_GEN_CTRL, 1);
                Ok(())
            }
            Modelo::B8727 => {
                if self.gestion_apaga_envio {
                    phy.escribir(c, PMA, r::MDIO_PMA_REG_TX_DISABLE, 1);
                }
                self.laser(c, i, false)?;
                phy.escribir(c, PMA, r::MDIO_PMA_LASI_CTRL, 0);
                Ok(())
            }
            _ => {
                let puerto = self.puerto_externo(c);
                patillas::poner(c, r::MISC_REGISTERS_GPIO_1, Nivel::Bajo, puerto)?;
                patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Bajo, puerto)
            }
        }
    }
}

/// Los puertos del chip y su sitio en la memoria compartida: en E1x los dos en
/// la misma, y desde E2 uno por camino.
fn puertos(c: &Chip, caminos: &[(u32, u32); 2]) -> [Sitio; 2] {
    [0u32, 1].map(|p| {
        let (camino, puerto) = if c.e1x() { (0, p) } else { (p as usize, 0) };
        let (shmem, shmem2) = caminos[camino];
        Sitio { shmem, shmem2, puerto }
    })
}

fn callar_avisos(c: &Chip, puerto: u32) {
    c.quitar(
        r::NIG_REG_MASK_INTERRUPT_PORT0 + puerto * 4,
        r::NIG_MASK_XGXS0_LINK_STATUS | r::NIG_MASK_XGXS0_LINK10G | r::NIG_MASK_SERDES0_LINK_STATUS | r::NIG_MASK_MI_INT,
    );
}

/// El externo `cual` de cada puerto, en el orden en que hay que tratarlos: el
/// de dirección par carga primero su firmware para los dos.
fn pareja(c: &Chip, sitios: &[Sitio; 2], cual: usize) -> Result<Option<[Phy; 2]>, Fallo> {
    let (Some(a), Some(b)) = (Phy::externo(c, &sitios[0], cual)?, Phy::externo(c, &sitios[1], cual)?) else {
        return Ok(None);
    };
    Ok(Some([a, b]))
}

fn comun_8073(c: &Chip, sitios: &[Sitio; 2], cual: usize) -> Result<(), Fallo> {
    reiniciar_externo(c, u32::from(patillas::cruzados(c)))?;
    let Some([uno, dos]) = pareja(c, sitios, cual)? else {
        return Ok(());
    };
    for (p, phy) in [(1, &dos), (0, &uno)] {
        callar_avisos(c, sitios[p].puerto);
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Alto, p as u32)?;
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 1 << 15);
    }
    espera::pausa_ms(150);
    let orden = if uno.direccion & 1 != 0 { [&uno, &dos] } else { [&dos, &uno] };
    for phy in orden {
        arrancar_rom(c, phy)?;
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_TX_POWER_DOWN, 0, 1 << 10);
    }
    espera::pausa_ms(600);
    for (p, phy) in [(1, orden[0]), (0, orden[1])] {
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_TX_POWER_DOWN, 1 << 10, 0);
        espera::pausa_ms(15);
        phy.cambiar(c, PMA, r::MDIO_PMA_REG_EDC_FFE_MAIN, 0, 1 << 12);
        patillas::poner(c, r::MISC_REGISTERS_GPIO_2, Nivel::Bajo, p)?;
    }
    Ok(())
}

fn comun_8726(c: &Chip, caminos: &[(u32, u32); 2], cual: usize) -> Result<(), Fallo> {
    c.poner(
        r::MISC_REG_GPIO_EVENT_EN,
        1 << r::MISC_REGISTERS_GPIO_3 | 1 << (r::MISC_REGISTERS_GPIO_3 + r::MISC_REGISTERS_GPIO_PORT_SHIFT),
    );
    reiniciar_externo(c, 0)?;
    espera::pausa_ms(5);
    for puerto in 0..2u32 {
        let (shmem, shmem2) = caminos[if c.e1x() { 0 } else { puerto as usize }];
        if let Some(phy) = Phy::externo(c, &Sitio { shmem, shmem2, puerto }, cual)? {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_GEN_CTRL, 1);
        }
        patillas::poner(c, r::MISC_REGISTERS_GPIO_0, Nivel::Alto, puerto)?;
    }
    Ok(())
}

fn comun_8727(c: &Chip, sitios: &[Sitio; 2], cual: usize) -> Result<(), Fallo> {
    let fabrica = c.leer(sitios[0].shmem + h::shmem_region__dev_info__port_hw_config__default_cfg as u32);
    let (patilla, puerto) = match fabrica {
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO0_P0 => (0, 0),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO1_P0 => (1, 0),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO2_P0 => (2, 0),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO3_P0 => (3, 0),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO0_P1 => (0, 1),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO1_P1 => (1, 1),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO2_P1 => (2, 1),
        r::PORT_HW_CFG_EXT_PHY_GPIO_RST_GPIO3_P1 => (3, 1),
        _ => (r::MISC_REGISTERS_GPIO_1, 1),
    };
    let puerto = puerto ^ u32::from(patillas::cruzados(c));
    patillas::poner(c, patilla, Nivel::Bajo, puerto)?;
    espera::pausa_ms(1);
    patillas::poner(c, patilla, Nivel::Alto, puerto)?;
    espera::pausa_ms(5);
    let Some([uno, dos]) = pareja(c, sitios, cual)? else {
        return Ok(());
    };
    for (sitio, phy) in [(&sitios[1], &dos), (&sitios[0], &uno)] {
        callar_avisos(c, sitio.puerto);
        phy.escribir(c, PMA, r::MDIO_PMA_REG_CTRL, 1 << 15);
    }
    espera::pausa_ms(150);
    let orden = if uno.direccion & 1 != 0 { [&uno, &dos] } else { [&dos, &uno] };
    for phy in orden {
        arrancar_rom(c, phy)?;
        phy.escribir(c, PMA, r::MDIO_PMA_REG_TX_DISABLE, 1);
    }
    Ok(())
}

/// Lo que se hace una sola vez tras encender el chip: arrancar los PHY externos
/// de todos los puertos, que comparten memoria y reinicio. `caminos` son las
/// memorias compartidas de este camino y del otro.
pub fn iniciar_comunes(c: &Chip, caminos: &[(u32, u32); 2]) -> Result<(), Fallo> {
    reloj_mdio(c, r::GRCBASE_EMAC0);
    reloj_mdio(c, r::GRCBASE_EMAC1);
    if c.e3() {
        c.poner(r::MISC_REG_GEN_PURP_HWG, 1);
    }
    // Si ya se apuntó su versión, los arrancó el firmware de gestión.
    if c.leer(caminos[0].0 + h::shmem_region__port_mb__ext_phy_fw_version as u32) != 0 {
        return Ok(());
    }
    let sitios = puertos(c, caminos);
    for cual in 1..=2 {
        let Some(phy) = Phy::externo(c, &Sitio { puerto: 0, ..sitios[0] }, cual)? else {
            continue;
        };
        match phy.modelo {
            Modelo::B8073 => comun_8073(c, &sitios, cual)?,
            Modelo::B8726 => comun_8726(c, caminos, cual)?,
            Modelo::B8727 => comun_8727(c, &sitios, cual)?,
            m if m.con_buzon() => crate::cobre::reiniciar_con_buzon(c, caminos)?,
            _ => {}
        }
    }
    Ok(())
}
