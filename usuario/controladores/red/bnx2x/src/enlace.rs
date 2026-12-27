//! El enlace de un puerto: qué PHY tiene, qué se les pide, cómo se levanta y se
//! apaga, y qué se hace cuando avisan de un cambio. Solo lo maneja la función
//! que lleva el puerto; las demás lo leen de la memoria compartida.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, espera};

use crate::carga;
use crate::chip::{Chip, Generacion};
use crate::cobre::texto_version;
use crate::hsi as h;
use crate::macs::{Mac, base_bmac, base_emac, base_xmac};
use crate::modulos::nombre_medio;
use crate::phy::{Modelo, Pedido, Phy, Sitio, flujo, medio, pedido_de_fabrica, rasgo, sabe};
use crate::regs as r;

const AN: u32 = r::MDIO_AN_DEVAD;
const PAUSA: u32 = r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_BOTH;
const PAUSA_ASIMETRICA: u32 = r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_PAUSE_ASYMMETRIC;
/// Más avisos sin recoger que estos se descartan.
const NOTAS: usize = 32;

/// Lo que cambia cada vez que se relee el enlace.
const RELEIDO: u32 = r::LINK_STATUS_SPEED_AND_DUPLEX_MASK
    | r::LINK_STATUS_LINK_UP
    | r::LINK_STATUS_PHYSICAL_LINK_FLAG
    | r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE
    | r::LINK_STATUS_RX_FLOW_CONTROL_FLAG_MASK
    | r::LINK_STATUS_TX_FLOW_CONTROL_FLAG_MASK
    | r::LINK_STATUS_PARALLEL_DETECTION_FLAG_MASK
    | r::LINK_STATUS_LINK_PARTNER_SYMMETRIC_PAUSE
    | r::LINK_STATUS_LINK_PARTNER_ASYMMETRIC_PAUSE;
const AVISOS_NIG: u32 = r::NIG_MASK_XGXS0_LINK_STATUS
    | r::NIG_MASK_XGXS0_LINK10G
    | r::NIG_MASK_SERDES0_LINK_STATUS
    | r::NIG_MASK_MI_INT;
const ESTADO_NIG: u32 = r::NIG_STATUS_XGXS0_LINK10G
    | r::NIG_STATUS_XGXS0_LINK_STATUS
    | r::NIG_STATUS_SERDES0_LINK_STATUS;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Luz {
    Apagada,
    /// Fija con el enlace y parpadeando con el tráfico.
    Normal,
}

/// Averías que se vigilan con el enlace ya levantado.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Falla {
    /// El otro extremo no recibe: solo un sentido del enlace funciona.
    MedioAbierto,
    /// El módulo dice que su láser falló.
    Laser,
}

/// Cómo está el enlace ahora.
#[derive(Clone, Copy)]
pub struct Vivo {
    pub xgxs: bool,
    pub sgmii: bool,
    /// Hay señal, aunque el enlace no se use.
    pub fisico: bool,
    pub medio_abierto: bool,
    pub sobrecorriente: bool,
    pub falla_laser: bool,
    /// El PHY interno engancha.
    pub interno_arriba: bool,
    pub arriba: bool,
    pub mac: Mac,
    pub velocidad: u32,
    pub completo: bool,
    pub flujo: u32,
    /// La pausa que se anuncia, con los bits de la cláusula 37.
    pub anuncio: u32,
    /// Lo que se publica en la memoria compartida (`LINK_STATUS_*`).
    pub estado: u32,
    /// El ahorro de energía (`SHMEM_EEE_*`).
    pub ahorro: u32,
    pub falla: bool,
    pub espera_kr2: u8,
    pub reintentos_kr: u8,
    pub turno_kr: bool,
}

impl Vivo {
    const NADA: Vivo = Vivo {
        xgxs: false,
        sgmii: false,
        fisico: false,
        medio_abierto: false,
        sobrecorriente: false,
        falla_laser: false,
        interno_arriba: false,
        arriba: false,
        mac: Mac::Ninguno,
        velocidad: 0,
        completo: true,
        flujo: flujo::NINGUNO,
        anuncio: 0,
        estado: 0,
        ahorro: 0,
        falla: false,
        espera_kr2: 0,
        reintentos_kr: 0,
        turno_kr: false,
    };
}

pub struct Enlace {
    /// El interno y hasta dos externos.
    pub phys: [Phy; 3],
    pub cuantos: usize,
    pub sitio: Sitio,
    pub mac: [u8; 6],
    /// Cómo están cruzados los carriles en la placa.
    pub carriles: u32,
    /// Cómo se reparten los dos externos.
    varios: u32,
    conmutador: u32,
    /// Quién lleva las luces, `SHARED_HW_CFG_LED_*`.
    pub modo_led: u32,
    /// La placa trae sus valores de preénfasis.
    pub previos_propios: bool,
    pub gestion_aprueba: bool,
    pub gestion_aprueba_dos: bool,
    pub gestion_apaga_envio: bool,
    /// La pausa que se ofrece cuando se deja a la negociación.
    pub anuncio_flujo: u32,
    /// Lo que se pide a cada externo; con un solo PHY, el primero.
    pub pedidos: [Pedido; 2],
    pub fabrica: [Pedido; 2],
    pub atributos: u32,
    /// El bit con que llega el aviso de que se puso o quitó un módulo.
    pub aviso_modulo: u32,
    pub iniciado: bool,
    /// Hubo un cambio que no vino por la atención del enlace.
    pub cambio: bool,
    pub notas: Vec<String>,
    pub v: Vivo,
}

impl Enlace {
    /// Reconoce los PHY del puerto. No los toca.
    pub fn reconocer(c: &Chip, mac: [u8; 6]) -> Result<Enlace, Fallo> {
        let sitio = Sitio { shmem: c.shmem, shmem2: c.shmem2, puerto: c.puerto() };
        let version = c.compartida(h::shmem_region__dev_info__bc_rev) >> 8;
        let varios = c.leer(sitio.hw(h::shmem_region__dev_info__port_hw_config__multi_phy_config));
        let rasgos = c.compartida(h::shmem_region__dev_info__shared_feature_config__config);
        let mut e = Enlace {
            phys: [Phy::NINGUNO; 3],
            cuantos: 1,
            sitio,
            mac,
            carriles: c.leer(sitio.hw(h::shmem_region__dev_info__port_hw_config__lane_config)),
            varios,
            conmutador: c.leer(sitio.preferencia(h::shmem_region__dev_info__port_feature_config__link_config))
                & r::PORT_FEATURE_CONNECTED_SWITCH_MASK,
            modo_led: c.compartida(h::shmem_region__dev_info__shared_hw_config__config)
                & r::SHARED_HW_CFG_LED_MODE_MASK,
            previos_propios: rasgos & r::SHARED_FEAT_CFG_OVERRIDE_PREEMPHASIS_CFG_ENABLED != 0,
            gestion_aprueba: version >= r::REQ_BC_VER_4_VRFY_FIRST_PHY_OPT_MDL,
            gestion_aprueba_dos: version >= r::REQ_BC_VER_4_VRFY_SPECIFIC_PHY_OPT_MDL,
            gestion_apaga_envio: version >= r::REQ_BC_VER_4_SFP_TX_DISABLE_SUPPORTED,
            anuncio_flujo: flujo::AMBOS,
            pedidos: [Pedido::NADA; 2],
            fabrica: [Pedido::NADA; 2],
            atributos: 0,
            aviso_modulo: 0,
            iniciado: false,
            cambio: false,
            notas: Vec::new(),
            v: Vivo::NADA,
        };
        e.phys[0] = Phy::interno(c, &sitio)?;
        if let Some(uno) = Phy::externo(c, &sitio, 1)? {
            e.phys[1] = uno;
            e.cuantos = 2;
            if let Some(dos) = Phy::externo(c, &sitio, 2)? {
                e.phys[2] = dos;
                e.cuantos = 3;
                if varios & r::PORT_HW_CFG_PHY_SWAPPED_ENABLED != 0 {
                    e.phys.swap(1, 2);
                }
            }
        }
        let medios = c.leer(sitio.hw(h::shmem_region__dev_info__port_hw_config__media_type));
        for i in 0..e.cuantos {
            // Los firmware de gestión viejos no reponen el reloj del bus MDIO.
            if version < r::REQ_BC_VER_4_MT_SUPPORTED {
                e.phys[i].rasgos |= rasgo::REPONER_RELOJ;
            }
            let ya = medios >> (r::PORT_HW_CFG_MEDIA_TYPE_PHY1_SHIFT * i as u32)
                & r::PORT_HW_CFG_MEDIA_TYPE_PHY0_MASK;
            if ya == 0 {
                e.apuntar_medio(c, i);
            }
        }
        for n in 0..2 {
            e.fabrica[n] = e.ajustar(n, pedido_de_fabrica(c, &sitio, n == 1));
        }
        e.pedidos = e.fabrica;
        e.repartir_pedidos();
        Ok(e)
    }

    /// Lo pedido, recortado a lo que sabe el PHY que lo atiende.
    fn ajustar(&self, n: usize, pedido: Pedido) -> Pedido {
        let mut p = pedido;
        let Some(phy) = self.quien(n) else {
            return p;
        };
        let sabe_negociar = phy.sabe & sabe::NEGOCIAR != 0;
        if p.velocidad == 0 && !sabe_negociar {
            p.velocidad = 10_000;
        }
        if p.flujo == flujo::AUTO && !sabe_negociar {
            p.flujo = flujo::NINGUNO;
        }
        p
    }

    /// El PHY que atiende el pedido `n`.
    fn quien(&self, n: usize) -> Option<&Phy> {
        (0..self.cuantos).rev().find(|i| self.pedido_de(*i) == n).and_then(|i| self.phys.get(i))
    }

    /// Qué pedido va al PHY `i`.
    pub fn pedido_de(&self, i: usize) -> usize {
        let cruzados = self.cuantos == 3 && self.varios & r::PORT_HW_CFG_PHY_SWAPPED_ENABLED != 0;
        match i {
            1 => usize::from(cruzados),
            2 => usize::from(!cruzados),
            _ => 0,
        }
    }

    fn repartir_pedidos(&mut self) {
        for i in 0..self.cuantos {
            self.phys[i].pedido = self.pedidos[self.pedido_de(i)];
        }
    }

    pub fn presentes(&self) -> &[Phy] {
        self.phys.get(..self.cuantos).unwrap_or(&self.phys)
    }

    /// Los índices de los PHY externos.
    pub fn externos(&self) -> core::ops::Range<usize> {
        1..self.cuantos
    }

    /// El tráfico sale del PHY interno a la placa o a la jaula, sin externos.
    pub fn directo(&self) -> bool {
        self.cuantos == 1
    }

    pub fn conmutador_10g(&self) -> bool {
        self.conmutador == r::PORT_FEATURE_CON_SWITCH_10G_SWITCH
    }

    pub fn carril_maestro(&self) -> u32 {
        (self.carriles & r::PORT_HW_CFG_LANE_SWAP_CFG_MASTER_MASK) >> r::PORT_HW_CFG_LANE_SWAP_CFG_MASTER_SHIFT
    }

    /// Alguno de sus PHY se quema si para el ventilador.
    pub fn requiere_ventilador(&self) -> bool {
        self.phys[1..].iter().any(|p| p.tiene(rasgo::VENTILADOR))
    }

    /// Con dos externos, cuál manda.
    pub fn preferido(&self) -> u32 {
        let v = self.varios & r::PORT_HW_CFG_PHY_SELECTION_MASK;
        if self.varios & r::PORT_HW_CFG_PHY_SWAPPED_ENABLED == 0 {
            return v;
        }
        match v {
            r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY_PRIORITY => r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY_PRIORITY,
            r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY_PRIORITY => r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY_PRIORITY,
            r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY => r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY,
            r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY => r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY,
            otro => otro,
        }
    }

    pub fn anotar(&mut self, nota: String) {
        if self.notas.len() < NOTAS {
            self.notas.push(nota);
        }
    }

    pub fn anotar_si_falla(&mut self, listo: Result<(), Fallo>) {
        if let Err(e) = listo {
            self.anotar(format!("{}", e));
        }
    }

    // ---- Lo que se negocia ----

    /// La pausa que se anuncia para lo que se pidió a ese PHY.
    pub fn anuncio_ieee(&self, phy: &Phy) -> u32 {
        let quiere = if phy.pedido.flujo == flujo::AUTO { self.anuncio_flujo } else { phy.pedido.flujo };
        let pausa = match quiere {
            flujo::ENVIO => PAUSA_ASIMETRICA,
            flujo::RECEPCION | flujo::AMBOS => PAUSA,
            _ => 0,
        };
        r::MDIO_COMBO_IEEE0_AUTO_NEG_ADV_FULL_DUPLEX | pausa
    }

    /// Anuncia la pausa por la cláusula 28 o la 73.
    pub fn anunciar_pausa(&mut self, c: &Chip, phy: &Phy) {
        self.v.anuncio = self.anuncio_ieee(phy);
        let mut poner = 0;
        if self.v.anuncio & PAUSA_ASIMETRICA == PAUSA_ASIMETRICA {
            poner |= r::MDIO_AN_REG_ADV_PAUSE_ASYMMETRIC;
        }
        if self.v.anuncio & PAUSA == PAUSA {
            poner |= r::MDIO_AN_REG_ADV_PAUSE_PAUSE;
        }
        phy.cambiar(c, AN, r::MDIO_AN_REG_ADV_PAUSE, r::MDIO_AN_REG_ADV_PAUSE_BOTH, poner);
    }

    /// De lo que anunciaron los dos (los bits 2 y 3 son los propios), qué pausa
    /// queda.
    pub fn resolver_pausa(&mut self, acuerdo: u32) {
        self.v.flujo = match acuerdo {
            0xb => flujo::ENVIO,
            0xe => flujo::RECEPCION,
            0x5 | 0x7 | 0xd | 0xf if self.anuncio_flujo == flujo::AMBOS => flujo::AMBOS,
            0x5 | 0x7 | 0xd | 0xf => flujo::RECEPCION,
            _ => flujo::NINGUNO,
        };
        if acuerdo & 1 != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_SYMMETRIC_PAUSE;
        }
        if acuerdo & 2 != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_ASYMMETRIC_PAUSE;
        }
    }

    fn pausa_externa(&mut self, c: &Chip, phy: &Phy) {
        let mut mia;
        let mut suya;
        if phy.modelo == Modelo::B54618 {
            mia = phy.leer22(c, 4);
            suya = phy.leer22(c, 5);
        } else {
            let por_cl37 = c.e3() && self.directo() && {
                let bits = (r::MDIO_WC_REG_GP2_STATUS_GP_2_4_CL73_AN_CMPL
                    | r::MDIO_WC_REG_GP2_STATUS_GP_2_4_CL37_LP_AN_CAP)
                    << self.carril_wc(c);
                phy.leer(c, AN, r::MDIO_WC_REG_GP2_STATUS_GP_2_4) & bits != bits
            };
            if por_cl37 {
                mia = (phy.leer(c, AN, r::MDIO_AN_REG_CL37_FC_LD) & PAUSA) << 3;
                suya = (phy.leer(c, AN, r::MDIO_AN_REG_CL37_FC_LP) & PAUSA) << 3;
            } else {
                mia = phy.leer(c, AN, r::MDIO_AN_REG_ADV_PAUSE);
                suya = phy.leer(c, AN, r::MDIO_AN_REG_LP_AUTO_NEG);
            }
        }
        mia &= r::MDIO_AN_REG_ADV_PAUSE_MASK;
        suya &= r::MDIO_AN_REG_ADV_PAUSE_MASK;
        self.resolver_pausa(mia >> 8 | suya >> 10);
    }

    /// Decide la pausa. Devuelve si salió de la negociación.
    pub fn flujo_externo(&mut self, c: &Chip, phy: &Phy) -> bool {
        self.v.flujo = flujo::NINGUNO;
        if phy.pedido.flujo != flujo::AUTO {
            if phy.pedido.velocidad == 0 {
                self.pausa_externa(c, phy);
            }
            self.v.flujo = phy.pedido.flujo;
        } else if phy.pedido.velocidad != 0 {
            self.v.flujo = self.anuncio_flujo;
        } else if self.v.estado & r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE != 0 {
            self.pausa_externa(c, phy);
            return true;
        }
        false
    }

    /// Si un PHY de la cláusula 45 terminó de negociar.
    pub fn negociacion_externa(&mut self, c: &Chip, phy: &Phy) {
        let (_, v) = phy.leer_dos(c, AN, r::MDIO_AN_REG_STATUS);
        if v & 1 << 5 != 0 {
            self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE;
        }
        if v & 1 == 0 {
            self.v.estado |= r::LINK_STATUS_PARALLEL_DETECTION_USED;
        }
    }

    /// Lo que dice el PHY interno de su velocidad. `false` si no se entiende.
    pub fn anotar_velocidad(&mut self, phy: &Phy, arriba: bool, clase: u32, completo: bool) -> bool {
        if phy.pedido.velocidad == 0 {
            self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_ENABLED;
        }
        self.v.interno_arriba = arriba;
        if !arriba {
            self.v.completo = true;
            self.v.flujo = flujo::NINGUNO;
            self.v.mac = Mac::Ninguno;
            return true;
        }
        self.v.estado |= r::LINK_STATUS_LINK_UP;
        let (velocidad, medio, entero) = match clase {
            r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10M => {
                (10, r::LINK_STATUS_SPEED_AND_DUPLEX_10THD, r::LINK_STATUS_SPEED_AND_DUPLEX_10TFD)
            }
            r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_100M => {
                (100, r::LINK_STATUS_SPEED_AND_DUPLEX_100TXHD, r::LINK_STATUS_SPEED_AND_DUPLEX_100TXFD)
            }
            r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_1G
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_1G_KX => {
                (1000, r::LINK_STATUS_SPEED_AND_DUPLEX_1000THD, r::LINK_STATUS_SPEED_AND_DUPLEX_1000TFD)
            }
            r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_2_5G => {
                (2500, r::LINK_STATUS_SPEED_AND_DUPLEX_2500THD, r::LINK_STATUS_SPEED_AND_DUPLEX_2500TFD)
            }
            r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10G_KX4
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10G_HIG
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10G_CX4
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10G_KR
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10G_SFI
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_10G_XFI => {
                (10_000, r::LINK_STATUS_SPEED_AND_DUPLEX_10GTFD, r::LINK_STATUS_SPEED_AND_DUPLEX_10GTFD)
            }
            r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_20G_DXGXS
            | r::MDIO_GP_STATUS_TOP_AN_STATUS1_ACTUAL_SPEED_20G_KR2 => {
                (20_000, r::LINK_STATUS_SPEED_AND_DUPLEX_20GTFD, r::LINK_STATUS_SPEED_AND_DUPLEX_20GTFD)
            }
            otra => {
                self.anotar(format!("el PHY interno dice una velocidad desconocida ({:#x})", otra));
                return false;
            }
        };
        self.v.velocidad = velocidad;
        self.v.estado |= if completo { entero } else { medio };
        true
    }

    /// Lo que anuncia el otro extremo por la placa (cláusula 73) y por la
    /// página propia de Broadcom.
    pub fn anotar_otro_extremo(&mut self, placa: u32, mas: u32) {
        if placa & r::MDIO_CL73_IEEEB1_AN_ADV2_ADVR_1000M_KX != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_1000TFD_CAPABLE;
        }
        let de_10g = r::MDIO_CL73_IEEEB1_AN_ADV2_ADVR_10G_KX4 | r::MDIO_CL73_IEEEB1_AN_ADV2_ADVR_10G_KR;
        let mas_10g = r::MDIO_OVER_1G_UP1_10G | r::MDIO_OVER_1G_UP1_10GH;
        if placa & de_10g != 0 || mas & mas_10g != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_10GXFD_CAPABLE;
        }
        if mas & r::MDIO_OVER_1G_UP1_2_5G != 0 {
            self.v.estado |= r::LINK_STATUS_LINK_PARTNER_2500XFD_CAPABLE;
        }
    }

    // ---- Lo que se publica en la memoria compartida ----

    pub fn publicar_estado(&self, c: &Chip) {
        c.escribir(self.sitio.buzon(h::shmem_region__port_mb__link_status), self.v.estado);
    }

    pub fn apuntar_atributos(&self, c: &Chip) {
        if let Some(en) = self.sitio.segunda(c, h::shmem2_region__link_attr_sync) {
            c.escribir(en, self.atributos);
        }
    }

    /// Las veces que cambió el enlace, para el firmware de gestión.
    fn contar_cambio(&self, c: &Chip, desde_cero: bool) {
        if let Some(en) = self.sitio.segunda(c, h::shmem2_region__link_change_count) {
            c.escribir(en, if desde_cero { 0 } else { c.leer(en).wrapping_add(1) });
        }
    }

    /// Lee de la memoria compartida cómo está el enlace, que lo lleva otra
    /// función o el firmware de gestión.
    pub fn releer(&mut self, c: &Chip) {
        self.v.estado = c.leer(self.sitio.buzon(h::shmem_region__port_mb__link_status));
        self.leer_ahorro(c);
        self.v.xgxs = true;
        self.v.sgmii = false;
        self.v.fisico = false;
        self.v.medio_abierto = false;
        self.v.falla_laser = false;
        self.deducir(c);
        let medios = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__media_type));
        for i in 0..self.cuantos {
            self.phys[i].medio = medios >> (r::PORT_HW_CFG_MEDIA_TYPE_PHY1_SHIFT * i as u32)
                & r::PORT_HW_CFG_MEDIA_TYPE_PHY0_MASK;
        }
        self.aviso_modulo = c.leer(self.sitio.hw(h::shmem_region__dev_info__port_hw_config__aeu_int_mask));
        if let Some(en) = self.sitio.segunda(c, h::shmem2_region__link_attr_sync) {
            self.atributos = c.leer(en);
        }
    }

    /// Saca de `estado` todo lo demás.
    fn deducir(&mut self, c: &Chip) {
        let estado = self.v.estado;
        if estado & r::LINK_STATUS_PHYSICAL_LINK_FLAG != 0 {
            self.v.fisico = true;
        }
        self.v.arriba = estado & r::LINK_STATUS_LINK_UP != 0;
        self.v.interno_arriba = self.v.arriba;
        self.v.completo = true;
        self.v.flujo = flujo::NINGUNO;
        if !self.v.arriba {
            self.v.velocidad = 0;
            self.v.mac = Mac::Ninguno;
            self.v.medio_abierto |= estado & r::LINK_STATUS_PHYSICAL_LINK_FLAG != 0;
            self.v.falla_laser |= estado & r::LINK_STATUS_SFP_TX_FAULT != 0;
            return;
        }
        let (velocidad, completo) = match estado & r::LINK_STATUS_SPEED_AND_DUPLEX_MASK {
            r::LINK_STATUS_SPEED_AND_DUPLEX_10THD => (10, false),
            r::LINK_STATUS_SPEED_AND_DUPLEX_10TFD => (10, true),
            r::LINK_STATUS_SPEED_AND_DUPLEX_100TXHD => (100, false),
            r::LINK_STATUS_SPEED_AND_DUPLEX_100T4 | r::LINK_STATUS_SPEED_AND_DUPLEX_100TXFD => (100, true),
            r::LINK_STATUS_SPEED_AND_DUPLEX_1000THD => (1000, false),
            r::LINK_STATUS_SPEED_AND_DUPLEX_1000TFD => (1000, true),
            r::LINK_STATUS_SPEED_AND_DUPLEX_2500THD => (2500, false),
            r::LINK_STATUS_SPEED_AND_DUPLEX_2500TFD => (2500, true),
            r::LINK_STATUS_SPEED_AND_DUPLEX_10GTFD => (10_000, true),
            r::LINK_STATUS_SPEED_AND_DUPLEX_20GTFD => (20_000, true),
            _ => (self.v.velocidad, true),
        };
        self.v.velocidad = velocidad;
        self.v.completo = completo;
        let envio = estado & r::LINK_STATUS_TX_FLOW_CONTROL_ENABLED != 0;
        let recepcion = estado & r::LINK_STATUS_RX_FLOW_CONTROL_ENABLED != 0;
        self.v.flujo = match (envio, recepcion) {
            (true, true) => flujo::AMBOS,
            (true, false) => flujo::ENVIO,
            (false, true) => flujo::RECEPCION,
            (false, false) => flujo::NINGUNO,
        };
        self.v.sgmii = matches!(velocidad, 10 | 100) || c.e3() && velocidad == 1000;
        self.v.mac = match (c.e3(), velocidad >= 10_000) {
            (true, true) => Mac::Xmac,
            (true, false) => Mac::Umac,
            (false, true) => Mac::Bmac,
            (false, false) => Mac::Emac,
        };
    }

    // ---- Levantar y apagar ----

    fn cerrar_salida(&self, c: &Chip, cerrar: bool) {
        c.escribir(r::NIG_REG_EGRESS_DRAIN0_MODE + self.sitio.puerto * 4, u32::from(cerrar));
    }

    fn callar_avisos(&self, c: &Chip) {
        c.quitar(r::NIG_REG_MASK_INTERRUPT_PORT0 + self.sitio.puerto * 4, AVISOS_NIG);
    }

    fn pedir_avisos(&self, c: &Chip) {
        let mut bits = if c.e3() {
            r::NIG_MASK_XGXS0_LINK_STATUS
        } else if self.conmutador_10g() {
            r::NIG_MASK_XGXS0_LINK10G | r::NIG_MASK_XGXS0_LINK_STATUS
        } else {
            r::NIG_MASK_SERDES0_LINK_STATUS
        };
        if !self.directo() {
            bits |= r::NIG_MASK_MI_INT;
        }
        c.poner(r::NIG_REG_MASK_INTERRUPT_PORT0 + self.sitio.puerto * 4, bits);
    }

    fn iniciar_interno(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        if c.e3() {
            return self.iniciar_warpcore(c);
        }
        self.iniciar_xgxs(c);
        Ok(())
    }

    fn iniciar_externo(&mut self, c: &mut Chip, i: usize) -> Result<(), Fallo> {
        match self.phys[i].modelo {
            Modelo::B8073 => self.iniciar_8073(c, i),
            Modelo::B8705 => self.iniciar_8705(c, i),
            Modelo::B8706 => self.iniciar_8706(c, i),
            Modelo::B8726 => self.iniciar_8726(c, i),
            Modelo::B8727 => self.iniciar_8727(c, i),
            Modelo::B8481 => self.iniciar_8481(c, i),
            Modelo::B54618 => self.iniciar_54618(c, i),
            Modelo::Sfx7101 => self.iniciar_7101(c, i),
            Modelo::B84823 | Modelo::B84833 | Modelo::B84834 | Modelo::B84858 => self.iniciar_848x3(c, i),
            Modelo::Ninguno | Modelo::Serdes | Modelo::Xgxs | Modelo::Warpcore => Ok(()),
        }
    }

    /// Prepara los PHY y los deja buscando enlace. Quien llama tiene el cerrojo
    /// del bus MDIO.
    pub fn iniciar(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        self.v = Vivo { ahorro: self.v.ahorro, ..Vivo::NADA };
        carga::abrir_recepcion(c, self.sitio.puerto, true);
        self.contar_cambio(c, true);
        self.callar_avisos(c);
        self.iniciar_emac(c)?;
        self.repartir_pedidos();
        if self.presentes().iter().any(|p| p.pedido.velocidad == 0) {
            self.v.estado |= r::LINK_STATUS_AUTO_NEGOTIATE_ENABLED;
        }
        if !c.e3() {
            self.despertar_serdes(c);
        }
        self.v.velocidad = self.phys[0].pedido.velocidad;
        if !c.e3() {
            self.preparar_xgxs(c)?;
        }
        if self.directo() || self.phys[1].tiene(rasgo::INTERNO_PRIMERO) {
            if self.v.velocidad == 0 && !c.e3() {
                self.deteccion_paralela(c);
            }
            self.iniciar_interno(c)?;
        }
        self.v.velocidad = self.phys[0].pedido.velocidad;
        if self.presentes().iter().skip(usize::from(!self.directo())).any(|p| p.fibra()) {
            self.v.estado |= r::LINK_STATUS_SERDES_LINK;
        }
        for i in self.externos() {
            if i == 2 && self.preferido() == r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY {
                continue;
            }
            self.iniciar_externo(c, i)?;
        }
        c.quitar(
            r::NIG_REG_STATUS_INTERRUPT_PORT0 + self.sitio.puerto * 4,
            ESTADO_NIG | r::NIG_MASK_MI_INT,
        );
        espera::pausa_ms(30);
        self.pedir_avisos(c);
        self.publicar_estado(c);
        self.publicar_ahorro(c);
        self.iniciado = true;
        Ok(())
    }

    /// Apaga el puerto y sus PHY. Hace todo lo que puede y devuelve el primer
    /// fallo.
    pub fn apagar(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let p = self.sitio.puerto;
        let mut primero = Ok(());
        let mut ver = |listo: Result<(), Fallo>| {
            if primero.is_ok() {
                primero = listo;
            }
        };
        self.v.estado = 0;
        self.contar_cambio(c, true);
        self.publicar_estado(c);
        self.olvidar_ahorro(c);
        self.callar_avisos(c);
        self.cerrar_salida(c, true);
        if !c.e3() {
            c.escribir(r::NIG_REG_BMAC0_OUT_EN + p * 4, 0);
            c.escribir(r::NIG_REG_EGRESS_EMAC0_OUT_EN + p * 4, 0);
        }
        ver(self.callar_macs(c));
        if !c.e3() {
            c.escribir(r::NIG_REG_NIG_EMAC0_EN + p * 4, 0);
        }
        espera::pausa_ms(10);
        self.relojes_mdio(c);
        self.poner_luces(c, Luz::Apagada, 0);
        let mut retenidos = false;
        for i in self.externos() {
            let phy = self.phys[i];
            ver(match phy.modelo {
                Modelo::B8481
                | Modelo::B84823
                | Modelo::B84833
                | Modelo::B84834
                | Modelo::B84858
                | Modelo::B54618 => self.apagar_cobre(c, i),
                _ => self.apagar_optico(c, i),
            });
            retenidos |= phy.tiene(rasgo::REARMAR);
        }
        if retenidos {
            self.rearmar(c, false);
            c.quitar(r::NIG_REG_LATCH_BC_0 + p * 4, 1 << r::NIG_LATCH_BC_ENABLE_MI_INT);
        }
        if c.e3() {
            ver(self.apagar_warpcore(c));
            self.paso_nig(c, false, false);
            if c.leer(r::MISC_REG_RESET_REG_2) & r::MISC_REGISTERS_RESET_REG_2_XMAC != 0 {
                c.escribir(base_xmac(p) + r::XMAC_REG_CTRL, r::XMAC_CTRL_REG_SOFT_RESET);
            }
        } else {
            self.apagar_xgxs(c);
            c.escribir(
                r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_2_CLEAR,
                r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0 << p,
            );
            c.escribir(r::NIG_REG_BMAC0_IN_EN + p * 4, 0);
            c.escribir(r::NIG_REG_EMAC0_IN_EN + p * 4, 0);
        }
        self.v = Vivo { ahorro: self.v.ahorro, ..Vivo::NADA };
        self.iniciado = false;
        primero
    }

    /// Tras una avería del ventilador: deja los PHY sin alimentar.
    pub fn cortar(&mut self, c: &Chip) -> Result<(), Fallo> {
        self.v.estado = 0;
        self.publicar_estado(c);
        self.callar_avisos(c);
        let mut primero = Ok(());
        for i in self.externos() {
            let listo = self.cortar_externo(c, i);
            if primero.is_ok() {
                primero = listo;
            }
        }
        if c.e3() {
            let listo = self.alimentar_modulo(c, 0, false);
            if primero.is_ok() {
                primero = listo;
            }
            c.escribir(r::MISC_REG_WC0_RESET, 0x0c0e);
            c.escribir(r::MISC_REG_LCPLL_E40_PWRDWN, 1);
            c.escribir(r::MISC_REG_LCPLL_E40_RESETB_ANA, 0);
            c.escribir(r::MISC_REG_LCPLL_E40_RESETB_DIG, 0);
        }
        primero
    }

    fn poner_luces(&self, c: &Chip, luz: Luz, velocidad: u32) {
        let en = |registro: u32, v: u32| c.escribir(registro + self.sitio.puerto * 4, v);
        let emac = base_emac(self.sitio.puerto) + r::EMAC_REG_EMAC_LED;
        for i in self.externos() {
            let phy = &self.phys[i];
            match phy.modelo {
                Modelo::B8727 => self.luces_8727(c, phy, luz),
                Modelo::B54618 => self.luces_54618(c, phy, luz),
                Modelo::Sfx7101 => self.luces_7101(c, phy, luz),
                Modelo::B8481 | Modelo::B84823 | Modelo::B84833 | Modelo::B84834 | Modelo::B84858 => {
                    self.luces_848xx(c, phy, luz);
                }
                _ => {}
            }
        }
        if luz == Luz::Apagada {
            en(r::NIG_REG_LED_10G_P0, 0);
            en(r::NIG_REG_LED_MODE_P0, r::SHARED_HW_CFG_LED_MAC1);
            if self.phys[1].modelo == Modelo::B54618 {
                c.quitar(
                    emac,
                    r::EMAC_LED_1000MB_OVERRIDE | r::EMAC_LED_100MB_OVERRIDE | r::EMAC_LED_10MB_OVERRIDE,
                );
            } else {
                c.poner(emac, r::EMAC_LED_OVERRIDE);
            }
            return;
        }
        if !self.v.arriba {
            return;
        }
        let modo = self.modo_led >> r::SHARED_HW_CFG_LED_MODE_SHIFT;
        if self.phys[1].modelo == Modelo::B8727 && c.generacion == Generacion::E2 && self.cuantos == 2 {
            if velocidad == 10_000 {
                en(r::NIG_REG_LED_MODE_P0, 0);
                en(r::NIG_REG_LED_10G_P0, 1);
                c.poner(emac, r::EMAC_LED_OVERRIDE);
            }
        } else if self.directo() {
            if c.e3() {
                en(r::NIG_REG_LED_MODE_P0, modo);
            } else {
                en(r::NIG_REG_LED_10G_P0, 1);
                en(r::NIG_REG_LED_MODE_P0, 0);
            }
        } else {
            let del_phy = self.modo_led == r::SHARED_HW_CFG_LED_EXTPHY2;
            let phy1 = r::SHARED_HW_CFG_LED_PHY1 >> r::SHARED_HW_CFG_LED_MODE_SHIFT;
            en(r::NIG_REG_LED_MODE_P0, if del_phy { phy1 } else { modo });
        }
        en(r::NIG_REG_LED_CONTROL_OVERRIDE_TRAFFIC_P0, 0);
        en(
            r::NIG_REG_LED_CONTROL_BLINK_RATE_P0,
            if c.e3() { r::LED_BLINK_RATE_VAL_E3 } else { r::LED_BLINK_RATE_VAL_E1X_E2 },
        );
        en(r::NIG_REG_LED_CONTROL_BLINK_RATE_ENA_P0, 1);
        c.quitar(emac, r::EMAC_LED_OVERRIDE);
        if c.e1() && matches!(velocidad, 2500 | 1000 | 100 | 10) {
            // En el 57710 el tráfico por debajo de 10 Gbit/s no mueve la luz.
            en(r::NIG_REG_LED_CONTROL_OVERRIDE_TRAFFIC_P0, 1);
            en(r::NIG_REG_LED_CONTROL_TRAFFIC_P0, 0);
            en(r::NIG_REG_LED_CONTROL_BLINK_TRAFFIC_P0, 1);
        }
    }

    // ---- Cambios ----

    fn rearmar(&self, c: &Chip, espera_aviso: bool) {
        let p = self.sitio.puerto;
        let retenido = c.leer(r::NIG_REG_LATCH_STATUS_0 + p * 8);
        let en = r::NIG_REG_STATUS_INTERRUPT_PORT0 + p * 4;
        if espera_aviso {
            c.poner(en, r::NIG_STATUS_EMAC0_MI_INT);
        } else {
            c.quitar(en, r::NIG_STATUS_EMAC0_MI_INT);
        }
        if retenido & 1 != 0 {
            c.escribir(r::NIG_REG_LATCH_STATUS_0 + p * 8, retenido & 0xffff);
        }
    }

    /// Da por vista la señal del PHY interno, que avisa por nivel.
    fn acusar_interno(&self, c: &Chip) {
        let en = r::NIG_REG_STATUS_INTERRUPT_PORT0 + self.sitio.puerto * 4;
        c.quitar(en, ESTADO_NIG);
        if !self.v.interno_arriba {
            return;
        }
        let bits = if c.e3() {
            r::NIG_STATUS_XGXS0_LINK_STATUS
        } else if self.v.velocidad >= 10_000 {
            r::NIG_STATUS_XGXS0_LINK10G
        } else if self.conmutador_10g() {
            1 << self.carril_maestro() << r::NIG_STATUS_XGXS0_LINK_STATUS_SIZE
        } else {
            r::NIG_STATUS_SERDES0_LINK_STATUS
        };
        c.poner(en, bits);
    }

    fn estado_externo(&mut self, c: &mut Chip, i: usize) -> bool {
        match self.phys[i].modelo {
            Modelo::B8073 => self.estado_8073(c, i),
            Modelo::B8705 => self.estado_8705(c, i),
            Modelo::B8706 | Modelo::B8726 => self.estado_8706(c, i),
            Modelo::B8727 => self.estado_8727(c, i),
            Modelo::B54618 => self.estado_54618(c, i),
            Modelo::Sfx7101 => self.estado_7101(c, i),
            Modelo::B8481 | Modelo::B84823 | Modelo::B84833 | Modelo::B84834 | Modelo::B84858 => {
                self.estado_848xx(c, i)
            }
            Modelo::Ninguno | Modelo::Serdes | Modelo::Xgxs | Modelo::Warpcore => false,
        }
    }

    /// Relee los PHY y enciende o apaga el MAC según cómo estén. Quien llama
    /// tiene el cerrojo del bus MDIO.
    pub fn actualizar(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let p = self.sitio.puerto;
        let antes = self.v.estado;
        let velocidad_antes = self.v.velocidad;
        self.v.medio_abierto = false;
        self.v.estado &= !RELEIDO;
        if c.e3() {
            self.elegir_carril(c, &self.phys[0]);
        } else {
            c.escribir(r::NIG_REG_NIG_EMAC0_EN + p * 4, 0);
        }

        // Cada externo se lee por su lado: solo cuenta el que manda.
        let mut leidos = [Vivo::NADA; 3];
        let mut activo = 0;
        let mut alguno = false;
        for i in self.externos() {
            let propio = self.v;
            self.v = Vivo { ahorro: propio.ahorro, ..Vivo::NADA };
            let arriba = self.estado_externo(c, i);
            leidos[i] = self.v;
            self.v = propio;
            if !arriba {
                continue;
            }
            if !alguno {
                alguno = true;
                activo = i;
                continue;
            }
            match self.preferido() {
                r::PORT_HW_CFG_PHY_SELECTION_HARDWARE_DEFAULT
                | r::PORT_HW_CFG_PHY_SELECTION_FIRST_PHY_PRIORITY => activo = 1,
                r::PORT_HW_CFG_PHY_SELECTION_SECOND_PHY_PRIORITY => activo = 2,
                _ => alguno = false,
            }
        }
        if c.e3() { self.estado_warpcore(c) } else { self.estado_xgxs(c) }
        let elegido = leidos[activo];
        if activo > 0 {
            self.v.flujo = elegido.flujo;
            self.v.estado |= elegido.estado;
            self.v.completo = elegido.completo;
            self.v.ahorro = elegido.ahorro;
            if activo == 1 && self.phys[2].modelo == Modelo::B8727 {
                self.laser(c, 2, false)?;
            }
            if self.phys[activo].fibra() {
                self.v.estado |= r::LINK_STATUS_SERDES_LINK;
            } else {
                self.v.estado &= !r::LINK_STATUS_SERDES_LINK;
            }
        }
        if let Some(i) = self.externos().find(|i| self.phys[*i].tiene(rasgo::REARMAR)) {
            self.rearmar(c, i == activo);
        }
        if self.v.interno_arriba {
            if !self.directo() && alguno && elegido.velocidad != self.v.velocidad {
                // Todavía no se pusieron de acuerdo el interno y el externo.
                self.v.interno_arriba = false;
            } else if velocidad_antes != self.v.velocidad {
                self.cerrar_salida(c, false);
                espera::pausa_ms(1);
            }
        }
        self.acusar_interno(c);
        if !self.directo()
            && !self.phys[1].tiene(rasgo::INTERNO_PRIMERO)
            && alguno
            && !self.v.interno_arriba
        {
            // El interno se pone a la velocidad que consiguió el externo.
            self.v.velocidad = elegido.velocidad;
            self.v.sgmii = self.v.velocidad < 1000;
            self.iniciar_interno(c)?;
        }
        self.v.arriba = self.v.interno_arriba && (alguno || self.directo()) && !elegido.falla;
        let listo = if self.v.arriba { self.subir(c) } else { self.bajar(c) };
        if (antes ^ self.v.estado) & r::LINK_STATUS_LINK_UP != 0 {
            self.contar_cambio(c, false);
        }
        listo
    }

    fn subir(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        self.v.estado |= r::LINK_STATUS_LINK_UP | r::LINK_STATUS_PHYSICAL_LINK_FLAG;
        self.v.fisico = true;
        if self.pausa_envio() {
            self.v.estado |= r::LINK_STATUS_TX_FLOW_CONTROL_ENABLED;
        }
        if self.pausa_recepcion() {
            self.v.estado |= r::LINK_STATUS_RX_FLOW_CONTROL_ENABLED;
        }
        self.encender_mac(c)?;
        if c.e3() {
            self.poner_luces(c, Luz::Normal, self.v.velocidad);
            self.activar_ahorro(c);
        } else if self.v.velocidad >= 10_000 {
            self.poner_luces(c, Luz::Normal, 10_000);
        } else if self.v.estado & r::LINK_STATUS_AUTO_NEGOTIATE_COMPLETE != 0
            && !self.v.sgmii
            && self.directo()
        {
            self.fuerza_1g(c);
        }
        self.cerrar_salida(c, false);
        self.publicar_estado(c);
        self.publicar_ahorro(c);
        self.vigilar_medio_abierto(c)?;
        espera::pausa_ms(20);
        Ok(())
    }

    fn bajar(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        self.poner_luces(c, Luz::Apagada, 0);
        self.v.fisico = false;
        self.v.mac = Mac::Ninguno;
        self.v.estado &= !RELEIDO;
        self.v.velocidad = 0;
        self.publicar_estado(c);
        self.cerrar_salida(c, true);
        if !c.e3() {
            c.escribir(r::NIG_REG_NIG_EMAC0_EN + self.sitio.puerto * 4, 0);
        }
        espera::pausa_ms(10);
        if c.e3() {
            self.soltar_ahorro(c);
        }
        self.callar_macs(c)
    }

    // ---- Vigilancia ----

    /// Anota que una falla apareció o se fue, y corta o repone el tráfico.
    /// Devuelve si cambió algo.
    pub fn juzgar_falla(&mut self, c: &Chip, cual: Falla, hay: bool) -> bool {
        let (antes, apunte, texto) = match cual {
            Falla::MedioAbierto => {
                (self.v.medio_abierto, 0, "el otro extremo del enlace dice que no recibe")
            }
            Falla::Laser => (self.v.falla_laser, r::LINK_STATUS_SFP_TX_FAULT, "el módulo SFP dice que su láser falla"),
        };
        if antes == hay {
            return false;
        }
        if !self.v.fisico {
            return true;
        }
        match cual {
            Falla::MedioAbierto => self.v.medio_abierto = hay,
            Falla::Laser => self.v.falla_laser = hay,
        }
        if hay {
            self.anotar(String::from(texto));
            self.v.estado = self.v.estado & !r::LINK_STATUS_LINK_UP | apunte;
        } else {
            self.v.estado = self.v.estado & !apunte | r::LINK_STATUS_LINK_UP;
        }
        self.cerrar_salida(c, hay);
        self.deducir(c);
        self.poner_luces(c, if hay { Luz::Apagada } else { Luz::Normal }, 10_000);
        self.publicar_estado(c);
        self.cambio = true;
        true
    }

    /// Mira si el MAC de 10 Gbit/s recibe la señal de que el otro lado no oye.
    fn vigilar_medio_abierto(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        let p = self.sitio.puerto;
        if !self.presentes().iter().any(|f| f.tiene(rasgo::VIGILAR_FALLAS))
            || !self.v.fisico
            || c.leer(r::NIG_REG_EGRESS_EMAC0_PORT + p * 4) != 0
        {
            return Ok(());
        }
        let vivos = c.leer(r::MISC_REG_RESET_REG_2);
        let hay = if c.e3() && vivos & r::MISC_REGISTERS_RESET_REG_2_XMAC != 0 {
            self.limpiar_fallas_xmac(c);
            c.leer(base_xmac(p) + r::XMAC_REG_RX_LSS_STATUS) != 0
        } else if vivos & r::MISC_REGISTERS_RESET_REG_2_RST_BMAC0 << p != 0 {
            let registro = if c.generacion == Generacion::E2 {
                r::BIGMAC2_REGISTER_RX_LSS_STAT
            } else {
                r::BIGMAC_REGISTER_RX_LSS_STATUS
            };
            let mut v = [0u32; 2];
            c.leer_ancho(base_bmac(p) + registro, &mut v)?;
            v[0] != 0
        } else {
            return Ok(());
        };
        self.juzgar_falla(c, Falla::MedioAbierto, hay);
        Ok(())
    }

    /// El repaso de cada segundo. Quien llama tiene el cerrojo del bus MDIO.
    pub fn repasar(&mut self, c: &mut Chip) -> Result<(), Fallo> {
        if !self.iniciado {
            return Ok(());
        }
        self.vigilar_medio_abierto(c)?;
        if c.e3() { self.repasar_warpcore(c) } else { Ok(()) }
    }

    // ---- Lo que pide el usuario ----

    /// Las velocidades que da este puerto: las que sabe el PHY y permite la placa.
    pub fn velocidades(&self) -> Vec<u32> {
        let clases = [
            (sabe::M10 | sabe::M10_MEDIO, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_FULL | r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_HALF, 10),
            (sabe::M100 | sabe::M100_MEDIO, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_100M_FULL | r::PORT_HW_CFG_SPEED_CAPABILITY_D0_100M_HALF, 100),
            (sabe::G1 | sabe::G1_KX, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G, 1000),
            (sabe::G2_5, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_2_5G, 2500),
            (sabe::G10 | sabe::G10_KR, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G, 10_000),
            (sabe::G20_KR2 | sabe::G20_MLD2, r::PORT_HW_CFG_SPEED_CAPABILITY_D0_20G, 20_000),
        ];
        let da = |saber: u32, capacidad: u32| {
            (0..2).any(|n| self.quien(n).is_some_and(|p| p.sabe & saber != 0) && self.fabrica[n].anuncia(capacidad))
        };
        clases.iter().filter(|(s, cap, _)| da(*s, *cap)).map(|(_, _, v)| *v).collect()
    }

    /// Los bits de capacidad de una velocidad.
    fn capacidad(velocidad: u32) -> u32 {
        match velocidad {
            10 => r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_FULL | r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10M_HALF,
            100 => r::PORT_HW_CFG_SPEED_CAPABILITY_D0_100M_FULL | r::PORT_HW_CFG_SPEED_CAPABILITY_D0_100M_HALF,
            1000 => r::PORT_HW_CFG_SPEED_CAPABILITY_D0_1G,
            2500 => r::PORT_HW_CFG_SPEED_CAPABILITY_D0_2_5G,
            10_000 => r::PORT_HW_CFG_SPEED_CAPABILITY_D0_10G,
            20_000 => r::PORT_HW_CFG_SPEED_CAPABILITY_D0_20G,
            _ => 0,
        }
    }

    /// Vuelve a lo que trae la placa.
    pub fn pedir_todo(&mut self) {
        self.pedidos = self.fabrica;
    }

    /// Pide negociar solo estas velocidades, o fijar una. No toca nada si no se
    /// puede.
    pub fn pedir(&mut self, velocidades: &[u32], fija: Option<bool>) -> Result<(), Fallo> {
        let hay = self.velocidades();
        if let Some(v) = velocidades.iter().find(|v| !hay.contains(*v)) {
            return Err(Fallo::no_soportado(&format!("{} Mbit/s en este puerto", v)));
        }
        let Some(mayor) = velocidades.iter().copied().max() else {
            return Err(Fallo::no_soportado("un enlace sin ninguna velocidad"));
        };
        if fija == Some(false) && mayor > 100 {
            return Err(Fallo::no_soportado(&format!("medio dúplex a {} Mbit/s", mayor)));
        }
        let cobre = self.presentes().last().is_some_and(|p| p.medio == medio::COBRE);
        if fija.is_some() && cobre && mayor >= 1000 {
            return Err(Fallo::no_soportado("fijar 1 Gbit/s o más por cobre: ahí hay que negociar"));
        }
        let bits = velocidades.iter().fold(0, |b, v| b | Self::capacidad(*v));
        for n in 0..2 {
            if !self.fabrica[n].anuncia(bits) {
                continue;
            }
            let mut p = self.fabrica[n];
            match fija {
                Some(completo) => (p.velocidad, p.completo) = (mayor, completo),
                None => {
                    p.capacidades &= bits;
                    // La placa la trae fija: queda la mayor de las pedidas.
                    if p.velocidad != 0 {
                        p.velocidad = mayor;
                    }
                }
            }
            self.pedidos[n] = p;
        }
        Ok(())
    }

    pub fn describir(&self, c: &Chip) -> String {
        let mut texto = String::from("PHY ");
        texto.push_str(self.phys[0].modelo.nombre());
        for i in self.externos() {
            let phy = &self.phys[i];
            texto.push_str(&format!(" + {}", phy.modelo.nombre()));
            if phy.version_en != 0 {
                let v = c.leer(phy.version_en);
                if v != 0 && v != u32::MAX {
                    texto.push_str(&format!(" (firmware {})", texto_version(phy, v)));
                }
            }
        }
        for phy in self.presentes().iter().skip(usize::from(!self.directo())) {
            texto.push_str(&format!(", {}", nombre_medio(phy.medio)));
        }
        texto
    }
}
