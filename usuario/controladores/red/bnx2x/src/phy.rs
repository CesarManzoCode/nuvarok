//! Los PHY de un puerto: cuáles son, dónde están y cómo se leen y escriben sus
//! registros por MDIO. Un puerto tiene siempre el interno y, según la placa,
//! uno o dos externos.

use core::sync::atomic::{AtomicU32, Ordering};

use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::hsi as h;
use crate::regs as r;

/// Lo que sabe hacer un PHY.
pub mod sabe {
    pub const M10_MEDIO: u32 = 1 << 0;
    pub const M10: u32 = 1 << 1;
    pub const M100_MEDIO: u32 = 1 << 2;
    pub const M100: u32 = 1 << 3;
    pub const G1: u32 = 1 << 4;
    pub const G1_KX: u32 = 1 << 5;
    pub const G2_5: u32 = 1 << 6;
    pub const G10: u32 = 1 << 7;
    pub const G10_KR: u32 = 1 << 8;
    pub const G20_KR2: u32 = 1 << 9;
    pub const G20_MLD2: u32 = 1 << 10;
    pub const COBRE: u32 = 1 << 11;
    pub const FIBRA: u32 = 1 << 12;
    pub const NEGOCIAR: u32 = 1 << 13;
    /// 10, 100 y 1000 Mbit/s.
    pub const HASTA_G1: u32 = M10_MEDIO | M10 | M100_MEDIO | M100 | G1;
}

/// Particularidades de un PHY.
pub mod rasgo {
    /// No detecta sobrecorriente en el módulo.
    pub const SIN_SOBRECORRIENTE: u16 = 1 << 1;
    pub const VENTILADOR: u16 = 1 << 2;
    /// El interno se inicia antes que él.
    pub const INTERNO_PRIMERO: u16 = 1 << 3;
    /// Usa dos carriles del SerDes.
    pub const DOBLE: u16 = 1 << 4;
    /// Su aviso queda retenido y se rearma a mano.
    pub const REARMAR: u16 = 1 << 6;
    pub const MODULO_NO_APROBADO: u16 = 1 << 7;
    /// La primera revisión de los 578xx pide otra lectura tras cada acceso.
    pub const LECTURA_DE_RELLENO: u16 = 1 << 8;
    pub const RELOJ_B0: u16 = 1 << 10;
    pub const VIGILAR_FALLAS: u16 = 1 << 12;
    pub const AHORRO: u16 = 1 << 13;
    pub const REPONER_RELOJ: u16 = 1 << 15;
}

/// Qué hay al otro lado del conector, con los valores de la memoria compartida.
pub mod medio {
    pub const SIN_SABER: u32 = 0;
    pub const FIBRA_10G: u32 = 1;
    pub const XFP: u32 = 2;
    pub const CABLE_DIRECTO: u32 = 3;
    pub const COBRE: u32 = 4;
    pub const FIBRA_1G: u32 = 5;
    pub const PLACA: u32 = 0xf0;
    pub const CX4: u32 = 0xf1;
    pub const NADA: u32 = 0xff;
}

/// Control de flujo.
pub mod flujo {
    use crate::regs as r;
    pub const AUTO: u32 = r::PORT_FEATURE_FLOW_CONTROL_AUTO;
    pub const ENVIO: u32 = r::PORT_FEATURE_FLOW_CONTROL_TX;
    pub const RECEPCION: u32 = r::PORT_FEATURE_FLOW_CONTROL_RX;
    pub const AMBOS: u32 = r::PORT_FEATURE_FLOW_CONTROL_BOTH;
    pub const NINGUNO: u32 = r::PORT_FEATURE_FLOW_CONTROL_NONE;
}

/// Qué chip es, que decide cómo se inicia y se lee.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modelo {
    Ninguno,
    /// SerDes de 1 Gbit/s de los 5771x.
    Serdes,
    /// XGXS de los 5771x.
    Xgxs,
    /// El de los 578xx.
    Warpcore,
    B8073,
    B8705,
    B8706,
    B8726,
    /// Y el 8722, que se maneja igual.
    B8727,
    B8481,
    B84823,
    B84833,
    B84834,
    B84858,
    /// Y el 54616, que se maneja igual pero no ahorra energía.
    B54618,
    Sfx7101,
}

impl Modelo {
    pub fn nombre(&self) -> &'static str {
        match self {
            Modelo::Ninguno => "ninguno",
            Modelo::Serdes => "SerDes",
            Modelo::Xgxs => "XGXS",
            Modelo::Warpcore => "Warpcore",
            Modelo::B8073 => "BCM8073",
            Modelo::B8705 => "BCM8705",
            Modelo::B8706 => "BCM8706",
            Modelo::B8726 => "BCM8726",
            Modelo::B8727 => "BCM8722/8727",
            Modelo::B8481 => "BCM8481",
            Modelo::B84823 => "BCM84823",
            Modelo::B84833 => "BCM84833",
            Modelo::B84834 => "BCM84834",
            Modelo::B84858 => "BCM84858",
            Modelo::B54618 => "BCM54616/54618SE",
            Modelo::Sfx7101 => "SFX7101",
        }
    }

    /// El número con que lo conoce el firmware de gestión.
    pub fn tipo(&self) -> u32 {
        match self {
            Modelo::Ninguno => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_NOT_CONN,
            Modelo::Serdes | Modelo::Xgxs | Modelo::Warpcore => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_DIRECT,
            Modelo::B8073 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8073,
            Modelo::B8705 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8705,
            Modelo::B8706 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8706,
            Modelo::B8726 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8726,
            Modelo::B8727 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8727,
            Modelo::B8481 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8481,
            Modelo::B84823 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84823,
            Modelo::B84833 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84833,
            Modelo::B84834 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84834,
            Modelo::B84858 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84858,
            Modelo::B54618 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM54618SE,
            Modelo::Sfx7101 => r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_SFX7101,
        }
    }

    /// Los BCM8483x y 84858, que obedecen órdenes por un buzón.
    pub fn con_buzon(&self) -> bool {
        matches!(self, Modelo::B84833 | Modelo::B84834 | Modelo::B84858)
    }
}

/// Lo que se le pide a un PHY.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Pedido {
    /// Mbit/s; 0 es negociar.
    pub velocidad: u32,
    pub completo: bool,
    pub flujo: u32,
    /// Las que se anuncian, `PORT_HW_CFG_SPEED_CAPABILITY_D0_*`.
    pub capacidades: u32,
}

impl Pedido {
    pub const NADA: Pedido = Pedido { velocidad: 0, completo: true, flujo: flujo::NINGUNO, capacidades: 0 };

    pub fn anuncia(&self, bits: u32) -> bool {
        self.capacidades & bits != 0
    }
}

#[derive(Clone, Copy)]
pub struct Phy {
    pub modelo: Modelo,
    pub direccion: u32,
    /// Dispositivo MDIO del interno.
    pub dispositivo: u32,
    pub rasgos: u16,
    pub previo_rx: [u32; 4],
    pub previo_tx: [u32; 4],
    /// El EMAC por el que se le habla.
    pub mdio: u32,
    pub sabe: u32,
    pub medio: u32,
    /// Dónde apunta el firmware de gestión la versión de su firmware, o 0.
    pub version_en: u32,
    pub pedido: Pedido,
}

/// Un puerto visto desde la memoria compartida de su camino.
#[derive(Clone, Copy)]
pub struct Sitio {
    pub shmem: u32,
    pub shmem2: u32,
    pub puerto: u32,
}

impl Sitio {
    /// Dónde está un campo de la configuración del puerto.
    pub fn hw(&self, campo: usize) -> u32 {
        self.shmem.wrapping_add((campo + self.puerto as usize * h::MEDIDA_port_hw_cfg) as u32)
    }

    pub fn preferencia(&self, campo: usize) -> u32 {
        self.shmem.wrapping_add((campo + self.puerto as usize * h::MEDIDA_port_feat_cfg) as u32)
    }

    pub fn buzon(&self, campo: usize) -> u32 {
        self.shmem.wrapping_add((campo + self.puerto as usize * h::MEDIDA_drv_port_mb) as u32)
    }

    /// Una palabra por puerto de la segunda memoria compartida.
    pub fn segunda(&self, c: &Chip, campo: usize) -> Option<u32> {
        if self.shmem2 == 0 || self.shmem2 == u32::MAX {
            return None;
        }
        let campo = campo + 4 * self.puerto as usize;
        let largo = c.leer(self.shmem2.wrapping_add(h::shmem2_region__size as u32)) as usize;
        (largo > campo && largo != u32::MAX as usize).then(|| self.shmem2.wrapping_add(campo as u32))
    }
}

/// Accesos MDIO que no terminaron, para los informes.
pub static MDIO_FALLIDOS: AtomicU32 = AtomicU32::new(0);

/// Pone el reloj del bus MDIO y el formato de la cláusula 45.
pub fn reloj_mdio(c: &Chip, emac: u32) {
    let en = emac + r::EMAC_REG_EMAC_MDIO_MODE;
    let actual = c.leer(en);
    let cuenta = (if c.e3() { 74 } else { 49 }) << r::EMAC_MDIO_MODE_CLOCK_CNT_BITSHIFT;
    if actual & r::EMAC_MDIO_MODE_CLOCK_CNT == cuenta && actual & r::EMAC_MDIO_MODE_CLAUSE_45 != 0 {
        return;
    }
    let nuevo = actual & !(r::EMAC_MDIO_MODE_AUTO_POLL | r::EMAC_MDIO_MODE_CLOCK_CNT);
    c.escribir(en, nuevo | cuenta | r::EMAC_MDIO_MODE_CLAUSE_45);
    espera::pausa_us(40);
}

/// El EMAC que lleva el bus MDIO según la placa.
fn emac_del_bus(c: &Chip, acceso: u32, puerto: u32) -> u32 {
    let de = |n: u32| if n != 0 { r::GRCBASE_EMAC1 } else { r::GRCBASE_EMAC0 };
    let cruzado = u32::from(c.leer(r::NIG_REG_PORT_SWAP) != 0);
    match acceso {
        r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_EMAC0 => de(cruzado),
        r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_EMAC1 => de(1 ^ cruzado),
        r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_SWAPPED => de(puerto ^ 1),
        _ => de(puerto),
    }
}

impl Phy {
    pub const NINGUNO: Phy = Phy {
        modelo: Modelo::Ninguno,
        direccion: 0,
        dispositivo: 0,
        rasgos: rasgo::INTERNO_PRIMERO,
        previo_rx: [0xffff; 4],
        previo_tx: [0xffff; 4],
        mdio: 0,
        sabe: 0,
        medio: medio::NADA,
        version_en: 0,
        pedido: Pedido::NADA,
    };

    fn de(modelo: Modelo, rasgos: u16, sabe: u32, medio: u32) -> Phy {
        Phy { modelo, rasgos, sabe, medio, ..Phy::NINGUNO }
    }

    pub fn tiene(&self, rasgo: u16) -> bool {
        self.rasgos & rasgo != 0
    }

    pub fn fibra(&self) -> bool {
        self.sabe & sabe::FIBRA != 0
    }

    /// Una orden al bus MDIO.
    fn orden(&self, c: &Chip, orden: u32) -> Option<u32> {
        let en = self.mdio + r::EMAC_REG_EMAC_MDIO_COMM;
        c.escribir(en, orden | self.direccion << 21 | r::EMAC_MDIO_COMM_START_BUSY);
        for _ in 0..50 {
            espera::pausa_us(10);
            let v = c.leer(en);
            if v & r::EMAC_MDIO_COMM_START_BUSY == 0 {
                espera::pausa_us(5);
                return Some(v & r::EMAC_MDIO_COMM_DATA);
            }
        }
        MDIO_FALLIDOS.fetch_add(1, Ordering::Relaxed);
        None
    }

    fn acceso45(&self, c: &Chip, dispositivo: u32, registro: u32, orden: u32) -> u32 {
        if self.mdio == 0 {
            return 0;
        }
        if self.tiene(rasgo::REPONER_RELOJ) {
            reloj_mdio(c, self.mdio);
        }
        let estado = self.mdio + r::EMAC_REG_EMAC_MDIO_STATUS;
        if self.tiene(rasgo::RELOJ_B0) {
            c.poner(estado, r::EMAC_MDIO_STATUS_10MB);
        }
        let donde = dispositivo << 16;
        let valor = self
            .orden(c, donde | registro & 0xffff | r::EMAC_MDIO_COMM_COMMAND_ADDRESS)
            .and_then(|_| self.orden(c, donde | orden))
            .unwrap_or(0);
        if self.tiene(rasgo::LECTURA_DE_RELLENO) {
            let _ = self
                .orden(c, donde | 0xf | r::EMAC_MDIO_COMM_COMMAND_ADDRESS)
                .and_then(|_| self.orden(c, donde | r::EMAC_MDIO_COMM_COMMAND_READ_45));
        }
        if self.tiene(rasgo::RELOJ_B0) {
            c.quitar(estado, r::EMAC_MDIO_STATUS_10MB);
        }
        valor
    }

    /// Lee un registro de la cláusula 45. Si el bus no contesta da 0 y lo cuenta.
    pub fn leer(&self, c: &Chip, dispositivo: u32, registro: u32) -> u32 {
        self.acceso45(c, dispositivo, registro, r::EMAC_MDIO_COMM_COMMAND_READ_45)
    }

    pub fn escribir(&self, c: &Chip, dispositivo: u32, registro: u32, valor: u32) {
        self.acceso45(c, dispositivo, registro, valor & 0xffff | r::EMAC_MDIO_COMM_COMMAND_WRITE_45);
    }

    /// Dos lecturas: la primera da lo retenido y la segunda lo de ahora.
    pub fn leer_dos(&self, c: &Chip, dispositivo: u32, registro: u32) -> (u32, u32) {
        let primera = self.leer(c, dispositivo, registro);
        (primera, self.leer(c, dispositivo, registro))
    }

    /// Cambia los bits de `quitar` por los de `poner`.
    pub fn cambiar(&self, c: &Chip, dispositivo: u32, registro: u32, quitar: u32, poner: u32) {
        let v = self.leer(c, dispositivo, registro);
        self.escribir(c, dispositivo, registro, v & !quitar | poner);
    }

    pub fn escribir_lista(&self, c: &Chip, lista: &[(u32, u32, u32)]) {
        for (dispositivo, registro, valor) in lista {
            self.escribir(c, *dispositivo, *registro, *valor);
        }
    }

    /// Un registro del interno, que se guardan por bancos.
    pub fn leer_banco(&self, c: &Chip, banco: u32, registro: u32) -> u32 {
        self.leer(c, self.dispositivo, banco + (registro & 0xf))
    }

    pub fn escribir_banco(&self, c: &Chip, banco: u32, registro: u32, valor: u32) {
        self.escribir(c, self.dispositivo, banco + (registro & 0xf), valor);
    }

    fn acceso22(&self, c: &Chip, orden: u32) -> u32 {
        if self.mdio == 0 {
            return 0;
        }
        let modo_en = self.mdio + r::EMAC_REG_EMAC_MDIO_MODE;
        let modo = c.leer(modo_en);
        c.escribir(modo_en, modo & !r::EMAC_MDIO_MODE_CLAUSE_45);
        let valor = self.orden(c, orden).unwrap_or(0);
        c.escribir(modo_en, modo);
        valor
    }

    pub fn leer22(&self, c: &Chip, registro: u32) -> u32 {
        self.acceso22(c, registro << 16 | r::EMAC_MDIO_COMM_COMMAND_READ_22)
    }

    pub fn escribir22(&self, c: &Chip, registro: u32, valor: u32) {
        self.acceso22(c, registro << 16 | valor & 0xffff | r::EMAC_MDIO_COMM_COMMAND_WRITE_22);
    }

    /// Apunta la versión de su firmware donde la lee el de gestión.
    pub fn apuntar_version(&self, c: &Chip, version: u32) {
        if self.version_en != 0 {
            c.escribir(self.version_en, version);
        }
    }

    /// Los valores de preénfasis que trae la placa.
    fn cargar_previos(&mut self, c: &Chip, s: &Sitio, segundo: bool) {
        // El del segundo externo se toma de la tabla de recepción para los dos
        // sentidos, que es lo que usan los controladores conocidos.
        let (rx, tx) = if segundo {
            let en = h::shmem_region__dev_info__port_hw_config__xgxs_config2_rx;
            (en, en)
        } else {
            (
                h::shmem_region__dev_info__port_hw_config__xgxs_config_rx,
                h::shmem_region__dev_info__port_hw_config__xgxs_config_tx,
            )
        };
        let leer = |en: usize| {
            let a = c.leer(s.hw(en));
            let b = c.leer(s.hw(en + 8));
            [a >> 16, a & 0xffff, b >> 16, b & 0xffff]
        };
        self.previo_rx = leer(rx);
        self.previo_tx = leer(tx);
    }

    /// El PHY que va dentro del chip.
    pub fn interno(c: &Chip, s: &Sitio) -> Result<Phy, Fallo> {
        let conmutador = c.leer(s.preferencia(h::shmem_region__dev_info__port_feature_config__link_config))
            & r::PORT_FEATURE_CONNECTED_SWITCH_MASK;
        let mut phy;
        if c.e3() {
            phy = Phy::warpcore(c, s);
            phy.direccion = c.leer(r::MISC_REG_WC0_CTRL_PHY_ADDR) & 0xff;
        } else if conmutador == r::PORT_FEATURE_CON_SWITCH_1G_SWITCH {
            phy = Phy::de(
                Modelo::Serdes,
                0,
                sabe::HASTA_G1 | sabe::G2_5 | sabe::COBRE | sabe::NEGOCIAR,
                medio::COBRE,
            );
            phy.direccion = c.leer(r::NIG_REG_SERDES0_CTRL_PHY_ADDR + s.puerto * 0x10) & 0xff;
        } else if conmutador == r::PORT_FEATURE_CON_SWITCH_10G_SWITCH {
            phy = Phy::de(
                Modelo::Xgxs,
                0,
                sabe::HASTA_G1 | sabe::G2_5 | sabe::G10 | sabe::FIBRA | sabe::NEGOCIAR,
                medio::CX4,
            );
            phy.direccion = c.leer(r::NIG_REG_XGXS0_CTRL_PHY_ADDR + s.puerto * 0x18) & 0xff;
        } else {
            return Err(Fallo::no_soportado(&alloc::format!(
                "la placa no dice a qué SerDes está conectado el puerto ({:#x})",
                conmutador
            )));
        }
        phy.mdio = emac_del_bus(c, r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_BOTH, s.puerto);
        phy.dispositivo =
            if c.generacion == Generacion::E2 { r::E2_DEFAULT_PHY_DEV_ADDR } else { r::DEFAULT_PHY_DEV_ADDR };
        phy.cargar_previos(c, s, false);
        Ok(phy)
    }

    fn warpcore(c: &Chip, s: &Sitio) -> Phy {
        let mut rasgos = rasgo::VIGILAR_FALLAS;
        let (sabe, medio) = match salida_serdes(c, s) {
            r::PORT_HW_CFG_NET_SERDES_IF_SGMII => {
                (sabe::HASTA_G1 | sabe::FIBRA | sabe::NEGOCIAR, medio::COBRE)
            }
            r::PORT_HW_CFG_NET_SERDES_IF_XFI => (sabe::G1 | sabe::G10 | sabe::FIBRA, medio::XFP),
            r::PORT_HW_CFG_NET_SERDES_IF_SFI => (sabe::G1 | sabe::G10 | sabe::FIBRA, medio::FIBRA_10G),
            r::PORT_HW_CFG_NET_SERDES_IF_KR => {
                (sabe::G1_KX | sabe::G10_KR | sabe::FIBRA | sabe::NEGOCIAR, medio::PLACA)
            }
            r::PORT_HW_CFG_NET_SERDES_IF_DXGXS => {
                rasgos |= rasgo::DOBLE;
                (sabe::G20_MLD2 | sabe::FIBRA, medio::PLACA)
            }
            r::PORT_HW_CFG_NET_SERDES_IF_KR2 => {
                rasgos = rasgo::DOBLE;
                (sabe::G20_KR2 | sabe::G10_KR | sabe::G1_KX | sabe::NEGOCIAR | sabe::FIBRA, medio::PLACA)
            }
            _ => (
                sabe::HASTA_G1
                    | sabe::G1_KX
                    | sabe::G10
                    | sabe::G10_KR
                    | sabe::G20_KR2
                    | sabe::G20_MLD2
                    | sabe::FIBRA
                    | sabe::NEGOCIAR,
                medio::SIN_SABER,
            ),
        };
        rasgos |= if c.e3a0() { rasgo::LECTURA_DE_RELLENO } else { rasgo::RELOJ_B0 };
        Phy::de(Modelo::Warpcore, rasgos, sabe, medio)
    }

    /// El externo `cual` (1 o 2). `None` si la placa no lo tiene.
    pub fn externo(c: &Chip, s: &Sitio, cual: usize) -> Result<Option<Phy>, Fallo> {
        let campo = if cual == 1 {
            h::shmem_region__dev_info__port_hw_config__external_phy_config
        } else {
            h::shmem_region__dev_info__port_hw_config__external_phy_config2
        };
        let config = c.leer(s.hw(campo));
        let tipo = config & r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_MASK;
        let mut acceso = r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_BOTH;
        let sfp = sabe::G10 | sabe::G1 | sabe::FIBRA;
        let cobre = sabe::M100_MEDIO | sabe::M100 | sabe::G1 | sabe::G10 | sabe::COBRE | sabe::NEGOCIAR;
        let mut phy = match tipo {
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8073 => {
                acceso = r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_SWAPPED;
                Phy::de(Modelo::B8073, 0, sfp | sabe::G2_5 | sabe::NEGOCIAR, medio::PLACA)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8705 => {
                Phy::de(Modelo::B8705, rasgo::INTERNO_PRIMERO, sabe::G10 | sabe::FIBRA, medio::XFP)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8706 => {
                Phy::de(Modelo::B8706, rasgo::INTERNO_PRIMERO, sfp, medio::FIBRA_10G)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8726 => {
                acceso = r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_EMAC1;
                let rasgos = rasgo::INTERNO_PRIMERO | rasgo::VIGILAR_FALLAS;
                Phy::de(Modelo::B8726, rasgos, sfp | sabe::NEGOCIAR, medio::NADA)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8727
            | r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8727_NOC
            | r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8722 => {
                acceso = r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_EMAC1;
                let mut rasgos = rasgo::VENTILADOR | rasgo::VIGILAR_FALLAS;
                if tipo == r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8727_NOC {
                    rasgos |= rasgo::SIN_SOBRECORRIENTE;
                }
                Phy::de(Modelo::B8727, rasgos, sfp, medio::NADA)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM8481 => Phy::de(
                Modelo::B8481,
                rasgo::VENTILADOR | rasgo::REARMAR,
                cobre | sabe::M10_MEDIO | sabe::M10,
                medio::COBRE,
            ),
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84823 => Phy::de(
                Modelo::B84823,
                rasgo::VENTILADOR | rasgo::REARMAR | rasgo::VIGILAR_FALLAS,
                cobre | sabe::M10_MEDIO | sabe::M10,
                medio::COBRE,
            ),
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84833 => Phy::de(
                Modelo::B84833,
                rasgo::VENTILADOR | rasgo::REARMAR | rasgo::VIGILAR_FALLAS,
                cobre,
                medio::COBRE,
            ),
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84834 => {
                Phy::de(Modelo::B84834, rasgo::VENTILADOR | rasgo::REARMAR, cobre, medio::COBRE)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM84858 => {
                Phy::de(Modelo::B84858, rasgo::VENTILADOR | rasgo::REARMAR, cobre, medio::COBRE)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM54616 | r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM54618SE => {
                let se = tipo == r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_BCM54618SE;
                Phy::de(
                    Modelo::B54618,
                    rasgo::INTERNO_PRIMERO | if se { rasgo::AHORRO } else { 0 },
                    sabe::HASTA_G1 | sabe::COBRE | sabe::NEGOCIAR,
                    medio::COBRE,
                )
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_SFX7101 => {
                Phy::de(Modelo::Sfx7101, rasgo::VENTILADOR, sabe::G10 | sabe::COBRE | sabe::NEGOCIAR, medio::COBRE)
            }
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_DIRECT | r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_NOT_CONN => return Ok(None),
            r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_FAILURE => {
                return Err(Fallo::protocolo("la tarjeta quedó marcada con el ventilador averiado: su PHY está apagado"));
            }
            _ => {
                return Err(Fallo::no_soportado(&alloc::format!(
                    "el PHY externo de tipo {:#x}: no hay fuente con la que escribirlo",
                    tipo >> r::PORT_HW_CFG_XGXS_EXT_PHY_TYPE_SHIFT
                )));
            }
        };
        phy.direccion =
            (config & r::PORT_HW_CFG_XGXS_EXT_PHY_ADDR_MASK) >> r::PORT_HW_CFG_XGXS_EXT_PHY_ADDR_SHIFT;
        phy.cargar_previos(c, s, cual == 2);
        let config2 = c.leer(s.shmem.wrapping_add(h::shmem_region__dev_info__shared_hw_config__config2 as u32));
        if cual == 1 {
            phy.version_en = s.buzon(h::shmem_region__port_mb__ext_phy_fw_version);
            if config2 & r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_MASK != 0 {
                acceso = config2 & r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_MASK;
            }
        } else {
            phy.version_en = s.segunda(c, h::shmem2_region__ext_phy_fw_version2).unwrap_or(0);
            if config2 & r::SHARED_HW_CFG_MDC_MDIO_ACCESS2_MASK != 0 {
                acceso = (config2 & r::SHARED_HW_CFG_MDC_MDIO_ACCESS2_MASK)
                    >> (r::SHARED_HW_CFG_MDC_MDIO_ACCESS2_SHIFT - r::SHARED_HW_CFG_MDC_MDIO_ACCESS1_SHIFT);
            }
        }
        phy.mdio = emac_del_bus(c, acceso, s.puerto);
        // Los firmware viejos de los 8483x no hacen bien 100 Mbit/s.
        if phy.modelo.con_buzon() && phy.version_en != 0 {
            let version = c.leer(phy.version_en);
            if version & 0x7f <= 39 && (version & 0xf80) >> 7 <= 1 {
                phy.sabe &= !(sabe::M100 | sabe::M100_MEDIO);
            }
        }
        Ok(Some(phy))
    }
}

/// Por qué clase de enlace sale el SerDes de los 578xx.
pub fn salida_serdes(c: &Chip, s: &Sitio) -> u32 {
    c.leer(s.hw(h::shmem_region__dev_info__port_hw_config__default_cfg)) & r::PORT_HW_CFG_NET_SERDES_IF_MASK
}

/// Lo que la placa y su configuración piden para un PHY.
pub fn pedido_de_fabrica(c: &Chip, s: &Sitio, segundo: bool) -> Pedido {
    let (enlace, capacidades) = if segundo {
        (
            h::shmem_region__dev_info__port_feature_config__link_config2,
            h::shmem_region__dev_info__port_hw_config__speed_capability_mask2,
        )
    } else {
        (
            h::shmem_region__dev_info__port_feature_config__link_config,
            h::shmem_region__dev_info__port_hw_config__speed_capability_mask,
        )
    };
    let config = c.leer(s.preferencia(enlace));
    let (velocidad, completo) = match config & r::PORT_FEATURE_LINK_SPEED_MASK {
        r::PORT_FEATURE_LINK_SPEED_10M_HALF => (10, false),
        r::PORT_FEATURE_LINK_SPEED_10M_FULL => (10, true),
        r::PORT_FEATURE_LINK_SPEED_100M_HALF => (100, false),
        r::PORT_FEATURE_LINK_SPEED_100M_FULL => (100, true),
        r::PORT_FEATURE_LINK_SPEED_1G => (1000, true),
        r::PORT_FEATURE_LINK_SPEED_2_5G => (2500, true),
        r::PORT_FEATURE_LINK_SPEED_10G_CX4 => (10_000, true),
        r::PORT_FEATURE_LINK_SPEED_20G => (20_000, true),
        _ => (0, true),
    };
    let flujo = match config & r::PORT_FEATURE_FLOW_CONTROL_MASK {
        r::PORT_FEATURE_FLOW_CONTROL_AUTO => flujo::AUTO,
        r::PORT_FEATURE_FLOW_CONTROL_TX => flujo::ENVIO,
        r::PORT_FEATURE_FLOW_CONTROL_RX => flujo::RECEPCION,
        r::PORT_FEATURE_FLOW_CONTROL_BOTH => flujo::AMBOS,
        _ => flujo::NINGUNO,
    };
    Pedido { velocidad, completo, flujo, capacidades: c.leer(s.hw(capacidades)) & 0xffff_0000 }
}
