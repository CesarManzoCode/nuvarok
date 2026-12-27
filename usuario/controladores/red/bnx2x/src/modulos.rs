//! Las jaulas SFP+: saber si hay un módulo puesto, leer su memoria, reconocer
//! qué es (fibra de 10 o de 1 Gbit/s, cable directo), pedir al firmware de
//! gestión que lo apruebe y ajustar a él el PHY que lo atiende.

use alloc::format;
use alloc::string::String;

use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::enlace::{Enlace, Falla};
use crate::hsi as h;
use crate::patillas::{self, Nivel};
use crate::phy::{Modelo, Phy, medio, rasgo};
use crate::regs as r;
use crate::warpcore::reiniciar_carril;

const PMA: u32 = r::MDIO_PMA_DEVAD;
const WC: u32 = r::MDIO_WC_DEVAD;
/// Lo más que se lee de la memoria del módulo de una vez.
const TROZO: usize = r::SFP_EEPROM_PAGE_SIZE as usize;
/// La dirección de la memoria del módulo en su bus.
const MEMORIA: u32 = r::I2C_DEV_ADDR_A0;

/// Cómo hay que limpiar la señal que entrega el módulo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Senal {
    Lineal,
    Limitada,
    CablePasivo,
    CableActivo,
}

impl Senal {
    fn valor(self) -> u32 {
        match self {
            Senal::Lineal => r::EDC_MODE_LINEAR,
            Senal::Limitada => r::EDC_MODE_LIMITING,
            Senal::CablePasivo => r::EDC_MODE_PASSIVE_DAC,
            Senal::CableActivo => r::EDC_MODE_ACTIVE_DAC,
        }
    }
}

fn texto(bytes: &[u8]) -> String {
    let limpio: String = bytes.iter().map(|b| if (0x20..0x7f).contains(b) { *b as char } else { ' ' }).collect();
    String::from(limpio.trim())
}

/// Encamina el bus del firmware de gestión hasta la jaula del puerto.
fn elegir_jaula(e: &Enlace, c: &Chip) -> Result<(), Fallo> {
    let placa = c.leer(e.sitio.shmem + h::shmem_region__dev_info__shared_hw_config__board as u32);
    let puerto = c.leer(e.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_cmn_pin_cfg));
    let primera = placa & r::SHARED_HW_CFG_E3_I2C_MUX0_MASK;
    let segunda = (placa & r::SHARED_HW_CFG_E3_I2C_MUX1_MASK) >> r::SHARED_HW_CFG_E3_I2C_MUX1_SHIFT;
    patillas::poner_de_placa(c, primera, puerto & r::PORT_HW_CFG_E3_I2C_MUX0_MASK != 0)?;
    patillas::poner_de_placa(c, segunda, puerto & r::PORT_HW_CFG_E3_I2C_MUX1_MASK != 0)
}

fn bus_quieto(c: &Chip) -> bool {
    espera::hasta(10_000, || {
        c.leer(r::MCP_REG_MCPR_IMC_COMMAND) >> r::MCPR_IMC_COMMAND_IMC_STATUS_BITSHIFT & 3 == 1
    })
}

impl Enlace {
    /// La patilla que dice si hay módulo: su número y su puerto.
    fn patilla_modulo(&self, c: &Chip) -> Option<(u32, u32)> {
        if !c.e3() {
            return Some((r::MISC_REGISTERS_GPIO_3, self.sitio.puerto));
        }
        let config = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_sfp_ctrl));
        let patilla = (config & r::PORT_HW_CFG_E3_MOD_ABS_MASK) >> r::PORT_HW_CFG_E3_MOD_ABS_SHIFT;
        if !(r::PIN_CFG_GPIO0_P0..=r::PIN_CFG_GPIO3_P1).contains(&patilla) {
            return None;
        }
        let n = patilla - r::PIN_CFG_GPIO0_P0;
        Some((n & 3, n >> 2))
    }

    pub fn modulo_puesto(&self, c: &Chip) -> bool {
        self.patilla_modulo(c).is_some_and(|(patilla, puerto)| !patillas::leer(c, patilla, puerto))
    }

    /// Pide que avise al poner y al quitar un módulo. Devuelve el bit con que
    /// llega el aviso, o 0 si esta placa no lo tiene.
    pub fn avisar_modulo(&mut self, c: &Chip) -> Result<(), Fallo> {
        let con_aviso = c.e3() || self.externos().any(|i| self.phys[i].modelo == Modelo::B8726);
        let Some((patilla, puerto)) = self.patilla_modulo(c).filter(|_| con_aviso) else {
            return Ok(());
        };
        patillas::poner(c, patilla, Nivel::Suelta, puerto)?;
        let n = patilla + ((puerto ^ u32::from(patillas::cruzados(c))) << 2);
        self.aviso_modulo = r::AEU_INPUTS_ATTN_BITS_GPIO0_FUNCTION_0 << n;
        c.escribir(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__aeu_int_mask), self.aviso_modulo);
        let en = if self.sitio.puerto == 0 {
            r::MISC_REG_AEU_ENABLE1_FUNC_0_OUT_0
        } else {
            r::MISC_REG_AEU_ENABLE1_FUNC_1_OUT_0
        };
        c.poner(en, self.aviso_modulo);
        c.poner(r::MISC_REG_GPIO_EVENT_EN, 1 << n);
        Ok(())
    }

    /// El puerto de las patillas del láser y la luz en los 5771x.
    fn puerto_patillas(&self, c: &Chip) -> u32 {
        let puerto = if c.generacion == Generacion::E2 { c.camino() } else { self.sitio.puerto };
        puerto ^ u32::from(patillas::cruzados(c))
    }

    /// Enciende o apaga el láser del módulo del PHY `i`.
    pub fn laser(&self, c: &Chip, i: usize, encender: bool) -> Result<(), Fallo> {
        if c.e3() {
            return self.laser_e3(c, encender);
        }
        let como = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__sfp_ctrl))
            & r::PORT_HW_CFG_TX_LASER_MASK;
        if como == r::PORT_HW_CFG_TX_LASER_MDIO {
            let (quitar, poner) = if encender { (1 << 15, 0) } else { (0, 1 << 15) };
            self.phys[i].cambiar(c, PMA, r::MDIO_PMA_REG_PHY_IDENTIFIER, quitar, poner);
        } else if (r::PORT_HW_CFG_TX_LASER_GPIO0..=r::PORT_HW_CFG_TX_LASER_GPIO3).contains(&como) {
            let nivel = if encender { Nivel::Alto } else { Nivel::Bajo };
            patillas::poner(c, como - r::PORT_HW_CFG_TX_LASER_GPIO0, nivel, self.puerto_patillas(c))?;
        }
        Ok(())
    }

    /// Alimenta el módulo, donde la placa deja hacerlo.
    pub fn alimentar_modulo(&self, c: &Chip, i: usize, encender: bool) -> Result<(), Fallo> {
        let phy = self.phys[i];
        match phy.modelo {
            Modelo::B8727 if !phy.tiene(rasgo::SIN_SOBRECORRIENTE) => {
                phy.escribir(c, PMA, r::MDIO_PMA_REG_8727_GPIO_CTRL, if encender { 1 << 4 } else { 1 << 1 });
                Ok(())
            }
            Modelo::Warpcore => {
                let config = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_sfp_ctrl));
                let patilla = (config & r::PORT_HW_CFG_E3_PWR_DIS_MASK) >> r::PORT_HW_CFG_E3_PWR_DIS_SHIFT;
                patillas::poner_de_placa(c, patilla, !encender)
            }
            _ => Ok(()),
        }
    }

    /// La luz que avisa de un módulo averiado o no aprobado.
    pub fn luz_de_falla(&self, c: &Chip, encender: bool) -> Result<(), Fallo> {
        if c.e3() {
            let config = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_sfp_ctrl));
            let patilla =
                (config & r::PORT_HW_CFG_E3_FAULT_MDL_LED_MASK) >> r::PORT_HW_CFG_E3_FAULT_MDL_LED_SHIFT;
            return patillas::poner_de_placa(c, patilla, encender);
        }
        let cual = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__sfp_ctrl))
            & r::PORT_HW_CFG_FAULT_MODULE_LED_MASK;
        if !(r::PORT_HW_CFG_FAULT_MODULE_LED_GPIO0..=r::PORT_HW_CFG_FAULT_MODULE_LED_GPIO3).contains(&cual) {
            return Ok(());
        }
        let nivel = if encender { Nivel::Alto } else { Nivel::Bajo };
        let paso = r::PORT_HW_CFG_FAULT_MODULE_LED_GPIO1 - r::PORT_HW_CFG_FAULT_MODULE_LED_GPIO0;
        let patilla = (cual - r::PORT_HW_CFG_FAULT_MODULE_LED_GPIO0) / paso;
        patillas::poner(c, patilla, nivel, self.puerto_patillas(c))
    }

    /// Lee un trozo por el bus del firmware de gestión (578xx).
    fn leer_por_gestion(&self, c: &Chip, en: u32, datos: &mut [u8]) -> Result<(), Fallo> {
        elegir_jaula(self, c)?;
        let base = en & !3;
        let orden = r::MCP_REG_MCPR_IMC_COMMAND;
        c.poner(orden, r::MCPR_IMC_COMMAND_ENABLE);
        c.escribir(r::MCP_REG_MCPR_IMC_SLAVE_CONTROL, MEMORIA << 16 | base);
        c.escribir(
            orden,
            r::MCPR_IMC_COMMAND_ENABLE | r::MCPR_IMC_COMMAND_WRITE_OP << r::MCPR_IMC_COMMAND_OPERATION_BITSHIFT,
        );
        if !bus_quieto(c) {
            return Err(Fallo::plazo("escribir la dirección a la memoria del módulo SFP"));
        }
        c.escribir(
            orden,
            r::MCPR_IMC_COMMAND_ENABLE
                | r::MCPR_IMC_COMMAND_READ_OP << r::MCPR_IMC_COMMAND_OPERATION_BITSHIFT
                | TROZO as u32,
        );
        if !bus_quieto(c) {
            return Err(Fallo::plazo("leer la memoria del módulo SFP"));
        }
        let mut todo = [0u8; TROZO];
        for (i, cuatro) in todo.chunks_exact_mut(4).enumerate() {
            cuatro.copy_from_slice(&c.leer(r::MCP_REG_MCPR_IMC_DATAREG0 + 4 * i as u32).to_le_bytes());
        }
        for (d, o) in datos.iter_mut().zip(todo.iter().skip((en - base) as usize)) {
            *d = *o;
        }
        Ok(())
    }

    /// Lee un trozo por el PHY externo, que lleva el bus del módulo.
    fn leer_por_phy(&self, c: &Chip, phy: &Phy, en: u32, datos: &mut [u8]) -> Result<(), Fallo> {
        let control = r::MDIO_PMA_REG_SFP_TWO_WIRE_CTRL;
        let cuantos = datos.len() as u32;
        let bufer = if phy.modelo == Modelo::B8726 {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_SFP_TWO_WIRE_BYTE_CNT, cuantos | MEMORIA << 8);
            phy.escribir(c, PMA, r::MDIO_PMA_REG_SFP_TWO_WIRE_MEM_ADDR, en);
            phy.escribir(c, PMA, control, 0x2c0f);
            r::MDIO_PMA_REG_8726_TWO_WIRE_DATA_BUF
        } else {
            phy.escribir(c, PMA, r::MDIO_PMA_REG_8727_TWO_WIRE_SLAVE_ADDR, MEMORIA << 8 | 1);
            phy.leer(c, PMA, control);
            phy.escribir(c, PMA, r::MDIO_PMA_REG_SFP_TWO_WIRE_BYTE_CNT, cuantos.max(2));
            phy.escribir(c, PMA, r::MDIO_PMA_REG_SFP_TWO_WIRE_MEM_ADDR, en);
            phy.escribir(c, PMA, 0x8004, r::MDIO_PMA_REG_8727_TWO_WIRE_DATA_BUF);
            phy.escribir(c, PMA, control, 0x8002);
            espera::pausa_ms(1);
            r::MDIO_PMA_REG_8727_TWO_WIRE_DATA_BUF
        };
        let en_estado = |estado: u32| phy.leer(c, PMA, control) & r::MDIO_PMA_REG_SFP_TWO_WIRE_CTRL_STATUS_MASK == estado;
        espera::exigir("leer la memoria del módulo SFP por su PHY", 20_000, || {
            en_estado(r::MDIO_PMA_REG_SFP_TWO_WIRE_STATUS_COMPLETE)
        })?;
        for (i, d) in datos.iter_mut().enumerate() {
            *d = phy.leer(c, PMA, bufer + i as u32) as u8;
        }
        espera::exigir("soltar el bus del módulo SFP", 200_000, || {
            en_estado(r::MDIO_PMA_REG_SFP_TWO_WIRE_STATUS_IDLE)
        })
    }

    /// Lee la memoria del módulo que atiende el PHY `i`.
    fn leer_memoria(&self, c: &Chip, i: usize, en: u32, datos: &mut [u8], iniciando: bool) -> Result<(), Fallo> {
        let phy = self.phys[i];
        let mut en = en;
        let mut resto = datos;
        while !resto.is_empty() {
            let desfase = if phy.modelo == Modelo::Warpcore { (en & 3) as usize } else { 0 };
            let n = resto.len().min(TROZO - desfase);
            let (trozo, sigue) = resto.split_at_mut(n);
            match phy.modelo {
                Modelo::Warpcore => {
                    let mut listo = Ok(());
                    for vuelta in 0..3 {
                        // El bus de algunos módulos queda colgado: antes del
                        // último intento se les quita la alimentación.
                        if vuelta == 2 && !iniciando {
                            self.alimentar_modulo(c, i, false)?;
                            espera::pausa_ms(1);
                            self.alimentar_modulo(c, i, true)?;
                        }
                        listo = self.leer_por_gestion(c, en, trozo);
                        if listo.is_ok() {
                            break;
                        }
                    }
                    listo?;
                }
                Modelo::B8726 | Modelo::B8727 => self.leer_por_phy(c, &phy, en, trozo)?,
                _ => return Err(Fallo::no_soportado("leer un módulo SFP detrás de este PHY")),
            }
            en += n as u32;
            resto = sigue;
        }
        Ok(())
    }

    /// Mira qué módulo es y apunta el medio. Devuelve cómo tratar su señal.
    fn clasificar_modulo(&mut self, c: &Chip, i: usize) -> Result<Senal, Fallo> {
        self.phys[i].medio = medio::SIN_SABER;
        let mut v = [0u8; r::SFP_EEPROM_FC_TX_TECH_ADDR as usize + 1];
        self.leer_memoria(c, i, 0, &mut v, false)?;
        let campo = |en: u32| u32::from(v.get(en as usize).copied().unwrap_or(0));
        self.atributos &= !r::LINK_SFP_EEPROM_COMP_CODE_MASK;
        self.atributos |= campo(r::SFP_EEPROM_10G_COMP_CODE_ADDR) << r::LINK_SFP_EEPROM_COMP_CODE_SHIFT;
        self.apuntar_atributos(c);
        let mut senal = Senal::Limitada;
        let mut mirar_salida = false;
        match campo(r::SFP_EEPROM_CON_TYPE_ADDR) {
            r::SFP_EEPROM_CON_TYPE_VAL_COPPER => {
                self.phys[i].medio = medio::CABLE_DIRECTO;
                if campo(r::SFP_EEPROM_FC_TX_TECH_ADDR) & r::SFP_EEPROM_FC_TX_TECH_BITMASK_COPPER_ACTIVE == 0 {
                    senal = Senal::CablePasivo;
                } else if self.phys[i].modelo == Modelo::Warpcore {
                    senal = Senal::CableActivo;
                } else {
                    mirar_salida = true;
                }
            }
            r::SFP_EEPROM_CON_TYPE_VAL_UNKNOWN
            | r::SFP_EEPROM_CON_TYPE_VAL_LC
            | r::SFP_EEPROM_CON_TYPE_VAL_RJ45 => {
                mirar_salida = true;
                let de_10g = r::SFP_EEPROM_10G_COMP_CODE_SR_MASK
                    | r::SFP_EEPROM_10G_COMP_CODE_LR_MASK
                    | r::SFP_EEPROM_10G_COMP_CODE_LRM_MASK;
                let de_1g = campo(r::SFP_EEPROM_1G_COMP_CODE_ADDR);
                if campo(r::SFP_EEPROM_10G_COMP_CODE_ADDR) & de_10g == 0 && de_1g != 0 {
                    self.phys[i].medio = medio::FIBRA_1G;
                    self.phys[i].pedido.velocidad = 1000;
                    if de_1g & r::SFP_EEPROM_1G_COMP_CODE_BASE_T != 0 {
                        // Los de cobre se reinician por la patilla del láser.
                        self.laser(c, i, false)?;
                        espera::pausa_ms(40);
                        self.laser(c, i, true)?;
                    }
                } else {
                    self.phys[i].medio = medio::FIBRA_10G;
                    self.phys[i].pedido.velocidad = self.pedidos[self.pedido_de(i)].velocidad;
                }
            }
            otro => {
                return Err(Fallo::no_soportado(&format!("un módulo SFP con conector de clase {:#x}", otro)));
            }
        }
        self.apuntar_medio(c, i);
        if mirar_salida {
            let mut opciones = [0u8; r::SFP_EEPROM_OPTIONS_SIZE as usize];
            self.leer_memoria(c, i, r::SFP_EEPROM_OPTIONS_ADDR, &mut opciones, false)?;
            let lineal = u32::from(opciones[0]) & r::SFP_EEPROM_OPTIONS_LINEAR_RX_OUT_MASK != 0;
            senal = if lineal { Senal::Lineal } else { Senal::Limitada };
        }
        Ok(senal)
    }

    /// El firmware de gestión de algunos fabricantes solo aprueba sus módulos.
    /// Devuelve si este pasa.
    fn aprobar_modulo(&mut self, c: &mut Chip, i: usize) -> bool {
        self.phys[i].rasgos &= !rasgo::MODULO_NO_APROBADO;
        let politica = self.politica_modulos(c);
        if politica == r::PORT_FEAT_CFG_OPT_MDL_ENFRCMNT_NO_ENFORCEMENT {
            return true;
        }
        let mensaje = if self.gestion_aprueba_dos {
            r::DRV_MSG_CODE_VRFY_SPECIFIC_PHY_OPT_MDL
        } else if self.gestion_aprueba && self.cuantos != 3 {
            r::DRV_MSG_CODE_VRFY_FIRST_PHY_OPT_MDL
        } else {
            self.anotar(String::from("el firmware de gestión exige aprobar los módulos SFP pero no sabe hacerlo"));
            return false;
        };
        let phy = self.phys[i];
        let cual = phy.direccion & r::FW_PARAM_PHY_ADDR_MASK
            | phy.modelo.tipo() & r::FW_PARAM_PHY_TYPE_MASK
            | phy.mdio << r::FW_PARAM_MDIO_CTRL_OFFSET;
        match c.gestion(mensaje, cual) {
            Ok(r::FW_MSG_CODE_VRFY_OPT_MDL_SUCCESS) => return true,
            Ok(_) => {}
            Err(e) => self.anotar(format!("aprobar el módulo SFP: {}", e)),
        }
        let mut marca = [0u8; r::SFP_EEPROM_VENDOR_NAME_SIZE as usize];
        let mut pieza = [0u8; r::SFP_EEPROM_PART_NO_SIZE as usize];
        let _ = self.leer_memoria(c, i, r::SFP_EEPROM_VENDOR_NAME_ADDR, &mut marca, false);
        let _ = self.leer_memoria(c, i, r::SFP_EEPROM_PART_NO_ADDR, &mut pieza, false);
        let solo_aviso = politica == r::PORT_FEAT_CFG_OPT_MDL_ENFRCMNT_WARNING_MSG;
        self.anotar(format!(
            "el fabricante de la tarjeta no aprueba el módulo SFP {} {}{}",
            texto(&marca),
            texto(&pieza),
            if solo_aviso { "" } else { ": la configuración de la tarjeta manda apagarlo" }
        ));
        if !solo_aviso {
            self.phys[i].rasgos |= rasgo::MODULO_NO_APROBADO;
        }
        false
    }

    /// Qué manda la configuración de la tarjeta con los módulos no aprobados.
    fn politica_modulos(&self, c: &Chip) -> u32 {
        c.leer(self.sitio.preferencia(h::shmem_region__dev_info__port_feature_config__config))
            & r::PORT_FEAT_CFG_OPT_MDL_ENFRCMNT_MASK
    }

    /// Reconoce el módulo puesto y ajusta el PHY que lo atiende.
    pub fn reconocer_modulo(&mut self, c: &mut Chip, i: usize) -> Result<(), Fallo> {
        self.laser(c, i, true)?;
        self.alimentar_modulo(c, i, true)?;
        let senal = self.clasificar_modulo(c, i).map_err(|e| e.en("reconocer el módulo SFP"))?;
        let aprobado = self.aprobar_modulo(c, i);
        self.luz_de_falla(c, !aprobado)?;
        let politica = self.politica_modulos(c);
        if !aprobado && politica == r::PORT_FEAT_CFG_OPT_MDL_ENFRCMNT_POWER_DOWN {
            return self.alimentar_modulo(c, i, false);
        }
        self.ajustar_senal(c, i, senal);
        if !aprobado && politica == r::PORT_FEAT_CFG_OPT_MDL_ENFRCMNT_DISABLE_TX_LASER {
            self.laser(c, i, false)?;
        }
        Ok(())
    }

    fn ajustar_senal(&self, c: &Chip, i: usize, senal: Senal) {
        let phy = self.phys[i];
        match phy.modelo {
            Modelo::B8726 => {
                let actual = phy.leer(c, PMA, r::MDIO_PMA_REG_ROM_VER2);
                if senal == Senal::Limitada {
                    phy.escribir(c, PMA, r::MDIO_PMA_REG_ROM_VER2, r::EDC_MODE_LIMITING);
                } else if actual == r::EDC_MODE_LIMITING {
                    // Pasar a lineal solo vale una vez cargado su firmware.
                    phy.escribir_lista(
                        c,
                        &[
                            (PMA, r::MDIO_PMA_REG_LRM_MODE, 0),
                            (PMA, r::MDIO_PMA_REG_ROM_VER2, 0x128),
                            (PMA, r::MDIO_PMA_REG_MISC_CTRL0, 0x4008),
                            (PMA, r::MDIO_PMA_REG_LRM_MODE, 0xaaaa),
                        ],
                    );
                }
            }
            Modelo::B8727 => {
                let en = r::MDIO_PMA_REG_PHY_IDENTIFIER;
                phy.cambiar(c, PMA, en, 1 << 9, 0);
                phy.cambiar(c, PMA, r::MDIO_PMA_REG_ROM_VER2, 0xff, senal.valor() & 0xff);
                phy.cambiar(c, PMA, en, 0, 1 << 9);
            }
            Modelo::Warpcore => {
                let modo = match senal {
                    Senal::Lineal | Senal::Limitada => r::MDIO_WC_REG_UC_INFO_B1_FIRMWARE_MODE_DEFAULT,
                    Senal::CablePasivo | Senal::CableActivo => r::MDIO_WC_REG_UC_INFO_B1_FIRMWARE_MODE_SFP_DAC,
                };
                let carril = self.carril_wc(c) << 2;
                let en = r::MDIO_WC_REG_UC_INFO_B1_FIRMWARE_MODE;
                phy.cambiar(c, WC, en, 0xf << carril, modo << carril);
                phy.leer(c, WC, en);
                // Su microcódigo mira el modo al salir del reinicio.
                reiniciar_carril(c, &phy, true);
                reiniciar_carril(c, &phy, false);
            }
            _ => {}
        }
    }

    /// Un módulo tarda hasta 300 ms en contestar desde que se enchufa.
    pub fn esperar_modulo(&self, c: &Chip, i: usize) -> Result<(), Fallo> {
        let mut uno = [0u8; 1];
        let listo = espera::hasta(600_000, || {
            let v = self.leer_memoria(c, i, 1, &mut uno, true).is_ok();
            if !v {
                espera::pausa_ms(5);
            }
            v
        });
        if listo { Ok(()) } else { Err(Fallo::plazo("que el módulo SFP recién puesto conteste")) }
    }

    /// Alguien puso o quitó un módulo.
    pub fn cambio_de_modulo(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let i = if c.e3() { 0 } else { 1 };
        if c.e3() {
            self.laser(c, i, true)?;
        }
        let Some((patilla, puerto)) = self.patilla_modulo(c) else {
            return Ok(());
        };
        self.luz_de_falla(c, true)?;
        if patillas::leer(c, patilla, puerto) {
            patillas::avisar(c, patilla, true, puerto)?;
            self.phys[i].medio = medio::NADA;
            self.anotar(String::from("se quitó el módulo SFP"));
            return Ok(());
        }
        self.relojes_mdio(c);
        if c.e3() {
            self.elegir_carril(c, &self.phys[i]);
        }
        self.alimentar_modulo(c, i, true)?;
        patillas::avisar(c, patilla, false, puerto)?;
        self.esperar_modulo(c, i)?;
        self.reconocer_modulo(c, i)?;
        self.anotar(format!("se puso un módulo SFP: {}", nombre_medio(self.phys[i].medio)));
        if c.e3() && self.iniciado {
            let phy = self.phys[i];
            // Con el carril en reinicio lo pondrá en marcha quien lo saque.
            if phy.leer(c, WC, r::MDIO_WC_REG_DIGITAL5_MISC6) == 0 {
                reiniciar_carril(c, &phy, true);
                self.poner_sfi(c);
                reiniciar_carril(c, &phy, false);
            }
        }
        Ok(())
    }

    /// Corta la alimentación de un módulo que pide demasiada corriente (578xx).
    pub fn vigilar_corriente(&mut self, c: &Chip) -> Result<(), Fallo> {
        let config = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_cmn_pin_cfg1));
        let patilla = (config & r::PORT_HW_CFG_E3_OVER_CURRENT_MASK) >> r::PORT_HW_CFG_E3_OVER_CURRENT_SHIFT;
        match patillas::leer_de_placa(c, patilla)? {
            Some(false) if !self.v.sobrecorriente => {
                self.v.sobrecorriente = true;
                self.anotar(String::from(
                    "el módulo SFP pide demasiada corriente y se le cortó: quítelo y revíselo antes de volver a ponerlo",
                ));
                self.alimentar_modulo(c, 0, false)
            }
            Some(true) => {
                self.v.sobrecorriente = false;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// El láser del módulo avisa que falló (578xx).
    pub fn vigilar_laser(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        if !self.modulo_puesto(c) {
            if self.v.estado & r::LINK_STATUS_SFP_TX_FAULT != 0 {
                self.v.estado &= !r::LINK_STATUS_SFP_TX_FAULT;
                self.v.falla_laser = false;
                self.publicar_estado(c);
            }
            return Ok(());
        }
        let config = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__e3_cmn_pin_cfg));
        let patilla = (config & r::PORT_HW_CFG_E3_TX_FAULT_MASK) >> r::PORT_HW_CFG_E3_TX_FAULT_SHIFT;
        let Some(falla) = patillas::leer_de_placa(c, patilla)? else {
            return Ok(());
        };
        if self.juzgar_falla(c, Falla::Laser, falla) && !self.phys[0].tiene(rasgo::MODULO_NO_APROBADO) {
            self.luz_de_falla(c, self.v.falla_laser)?;
        }
        Ok(())
    }

    /// Dice al firmware de gestión qué medio atiende el PHY `i`.
    pub fn apuntar_medio(&self, c: &Chip, i: usize) {
        let en = self.sitio.hw(h::shmem_region__dev_info__port_hw_config__media_type);
        let corrimiento = r::PORT_HW_CFG_MEDIA_TYPE_PHY1_SHIFT * i as u32;
        let mascara = r::PORT_HW_CFG_MEDIA_TYPE_PHY0_MASK;
        let v = c.leer(en) & !(mascara << corrimiento);
        c.escribir(en, v | (self.phys[i].medio & mascara) << corrimiento);
    }
}

pub fn nombre_medio(m: u32) -> &'static str {
    match m {
        medio::FIBRA_10G => "fibra de 10 Gbit/s",
        medio::XFP => "XFP",
        medio::CABLE_DIRECTO => "cable directo",
        medio::COBRE => "cobre (RJ45)",
        medio::FIBRA_1G => "fibra de 1 Gbit/s",
        medio::PLACA => "placa",
        medio::CX4 => "CX4",
        medio::NADA => "sin módulo",
        _ => "sin reconocer",
    }
}
