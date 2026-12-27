//! Qué recibe la función: sus direcciones, los grupos, el modo y el reparto
//! entre las colas.

use alloc::vec::Vec;

use controlador::Fallo;

use crate::chip::{Chip, Generacion};
use crate::estado::escribir_bytes;
use crate::hsi as h;
use crate::lenta::{DATOS, Ordenes};
use crate::regs as r;

/// Direcciones propias que se filtran, contando la principal.
pub const DIRECCIONES: usize = 16;
/// Grupos que caben en el 57710, que los compara enteros.
const GRUPOS_E1: usize = r::BNX2X_MAX_MULTICAST as usize;
/// Líneas de la memoria de direcciones que les tocan a cada función en los E1x.
const LINEAS_E1X: u32 = 32;

type Mac = [u8; 6];

/// Qué se acepta además de las direcciones y los grupos puestos.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Modo {
    Nada,
    Normal,
    TodosLosGrupos,
    Promiscuo,
}

/// Lo que el chip tiene puesto ahora.
#[derive(Default)]
pub struct Filtros {
    /// Cada dirección en su línea.
    direcciones: [Option<Mac>; DIRECCIONES],
    /// Los cajones en que caen los grupos, un bit por cada uno.
    cajones: [u32; 8],
    /// Líneas de grupos usadas en el 57710.
    lineas: usize,
}

/// En qué cajón cae un grupo: el byte alto de su CRC-32C sin inversiones.
fn cajon(mac: &Mac) -> usize {
    let mut c = 0u32;
    for b in mac {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0x82f6_3b78 } else { c >> 1 };
        }
    }
    (c >> 24) as usize
}

/// La dirección en tres mitades: alta, media y baja.
fn mitades(m: &Mac) -> [u16; 3] {
    [u16::from_be_bytes([m[0], m[1]]), u16::from_be_bytes([m[2], m[3]]), u16::from_be_bytes([m[4], m[5]])]
}

impl Filtros {
    /// El chip se reinició: no queda nada puesto.
    pub fn olvidar(&mut self) {
        *self = Filtros::default();
    }

    /// Deja puestas exactamente estas direcciones, `DIRECCIONES` como mucho.
    pub fn poner_direcciones(&mut self, o: &mut Ordenes<'_>, cliente: u32, quiere: &[Mac]) -> Result<(), Fallo> {
        for i in 0..DIRECCIONES {
            if let Some(m) = self.direcciones[i]
                && !quiere.contains(&m)
            {
                direccion(o, cliente, i as u32, &m, false)?;
                self.direcciones[i] = None;
            }
        }
        for m in quiere {
            if self.direcciones.contains(&Some(*m)) {
                continue;
            }
            let Some(i) = self.direcciones.iter().position(Option::is_none) else {
                return Err(Fallo::no_soportado("más direcciones propias de las que se filtran"));
            };
            direccion(o, cliente, i as u32, m, true)?;
            self.direcciones[i] = Some(*m);
        }
        Ok(())
    }

    /// `false` si no caben y hay que aceptar todos los grupos.
    pub fn caben(c: &Chip, grupos: usize) -> bool {
        !c.e1() || grupos <= GRUPOS_E1
    }

    pub fn poner_grupos(&mut self, o: &mut Ordenes<'_>, grupos: &[Mac]) -> Result<(), Fallo> {
        if o.c.e1() {
            return self.grupos_e1(o, grupos);
        }
        let mut quiere = [0u32; 8];
        for g in grupos {
            let n = cajon(g);
            quiere[n / 32] |= 1 << (n % 32);
        }
        if quiere == self.cajones {
            return Ok(());
        }
        if o.c.generacion == Generacion::E1h {
            o.c.escribir_palabras(r::BAR_TSTRORM_INTMEM + o.mc.iro(207).en(o.c.pfid), &quiere);
            self.cajones = quiere;
            return Ok(());
        }
        let cambian: Vec<usize> =
            (0..256).filter(|n| (quiere[n / 32] ^ self.cajones[n / 32]) >> (n % 32) & 1 != 0).collect();
        for tanda in cambian.chunks(r::MULTICAST_RULES_COUNT as usize) {
            let m = o.lenta.datos(h::MEDIDA_eth_multicast_rules_ramrod_data);
            m.escribir(DATOS + h::eth_multicast_rules_ramrod_data__header__rule_cnt, tanda.len() as u8);
            for (i, n) in tanda.iter().enumerate() {
                let en = DATOS + h::eth_multicast_rules_ramrod_data__rules + i * h::MEDIDA_eth_multicast_rules_cmd;
                let mut general = r::ETH_MULTICAST_RULES_CMD_RX_CMD | r::ETH_MULTICAST_RULES_CMD_TX_CMD;
                if quiere[n / 32] >> (n % 32) & 1 != 0 {
                    general |= r::ETH_MULTICAST_RULES_CMD_IS_ADD;
                }
                m.escribir(en + h::eth_multicast_rules_cmd__cmd_general_data, general as u8);
                m.escribir(en + h::eth_multicast_rules_cmd__func_id, o.c.pfid as u8);
                m.escribir(en + h::eth_multicast_rules_cmd__bin_id, *n as u8);
                m.escribir(en + h::eth_multicast_rules_cmd__engine_id, o.c.pfid as u8);
            }
            o.mandar(r::RAMROD_CMD_ID_ETH_MULTICAST_RULES, r::ETH_CONNECTION_TYPE, r::EVENT_RING_OPCODE_MULTICAST_RULES)?;
            for n in tanda {
                self.cajones[n / 32] ^= 1 << (n % 32);
            }
        }
        Ok(())
    }

    /// El 57710 guarda cada grupo en una línea; las que sobran se invalidan.
    fn grupos_e1(&mut self, o: &mut Ordenes<'_>, grupos: &[Mac]) -> Result<(), Fallo> {
        let grupos = grupos.get(..GRUPOS_E1).unwrap_or(grupos);
        let cuantas = grupos.len().max(self.lineas);
        if cuantas == 0 {
            return Ok(());
        }
        let m = o.lenta.datos(h::MEDIDA_mac_configuration_cmd);
        m.escribir(DATOS + h::mac_configuration_cmd__hdr__length, cuantas as u8);
        m.escribir(DATOS + h::mac_configuration_cmd__hdr__offset, (r::BNX2X_MAX_MULTICAST * (1 + o.c.pfid)) as u8);
        m.escribir(DATOS + h::mac_configuration_cmd__hdr__client_id, 0xffu16);
        for i in 0..cuantas {
            let en = DATOS + h::mac_configuration_cmd__config_table + i * h::MEDIDA_mac_configuration_entry;
            if let Some(g) = grupos.get(i) {
                let [alta, media, baja] = mitades(g);
                m.escribir(en + h::mac_configuration_entry__msb_mac_addr, alta);
                m.escribir(en + h::mac_configuration_entry__middle_mac_addr, media);
                m.escribir(en + h::mac_configuration_entry__lsb_mac_addr, baja);
                m.escribir(en + h::mac_configuration_entry__pf_id, o.c.pfid as u8);
                m.escribir(en + h::mac_configuration_entry__flags, r::MAC_CONFIGURATION_ENTRY_ACTION_TYPE as u8);
                m.escribir(en + h::mac_configuration_entry__clients_bit_vector, 1u32 << cliente_e1(o.c));
            }
        }
        o.mandar(r::RAMROD_CMD_ID_ETH_SET_MAC, r::ETH_CONNECTION_TYPE, r::EVENT_RING_OPCODE_SET_MAC)?;
        self.lineas = grupos.len();
        Ok(())
    }
}

/// El cliente de la primera cola de un E1x.
fn cliente_e1(c: &Chip) -> u32 {
    c.vn() << 2
}

/// Pone o quita una dirección. `linea` es la suya en la memoria de los E1x.
fn direccion(o: &mut Ordenes<'_>, cliente: u32, linea: u32, mac: &Mac, poner: bool) -> Result<(), Fallo> {
    let c = o.c;
    let [alta, media, baja] = mitades(mac);
    if c.e1x() {
        let m = o.lenta.datos(h::MEDIDA_mac_configuration_cmd);
        m.escribir(DATOS + h::mac_configuration_cmd__hdr__length, 1u8);
        m.escribir(DATOS + h::mac_configuration_cmd__hdr__offset, (c.pfid * LINEAS_E1X + linea) as u8);
        m.escribir(DATOS + h::mac_configuration_cmd__hdr__client_id, 0xffu16);
        let en = DATOS + h::mac_configuration_cmd__config_table;
        m.escribir(en + h::mac_configuration_entry__clients_bit_vector, 1u32 << (cliente & 31));
        m.escribir(en + h::mac_configuration_entry__pf_id, c.pfid as u8);
        if poner {
            m.escribir(en + h::mac_configuration_entry__msb_mac_addr, alta);
            m.escribir(en + h::mac_configuration_entry__middle_mac_addr, media);
            m.escribir(en + h::mac_configuration_entry__lsb_mac_addr, baja);
            let banderas = r::MAC_CONFIGURATION_ENTRY_ACTION_TYPE
                | r::ETH_VLAN_FILTER_ANY_VLAN << r::MAC_CONFIGURATION_ENTRY_VLAN_FILTERING_MODE_SHIFT;
            m.escribir(en + h::mac_configuration_entry__flags, banderas as u8);
        }
        return o.mandar(r::RAMROD_CMD_ID_ETH_SET_MAC, r::ETH_CONNECTION_TYPE, r::EVENT_RING_OPCODE_SET_MAC);
    }
    let m = o.lenta.datos(h::MEDIDA_eth_classify_rules_ramrod_data);
    m.escribir(DATOS + h::eth_classify_rules_ramrod_data__header__rule_cnt, 1u8);
    let en = DATOS + h::eth_classify_rules_ramrod_data__rules;
    let mut general = r::ETH_CLASSIFY_CMD_HEADER_RX_CMD
        | r::ETH_CLASSIFY_CMD_HEADER_TX_CMD
        | r::CLASSIFY_RULE_OPCODE_MAC << r::ETH_CLASSIFY_CMD_HEADER_OPCODE_SHIFT;
    if poner {
        general |= r::ETH_CLASSIFY_CMD_HEADER_IS_ADD;
    }
    m.escribir(en + h::eth_classify_mac_cmd__header__cmd_general_data, general as u8);
    m.escribir(en + h::eth_classify_mac_cmd__header__func_id, c.pfid as u8);
    m.escribir(en + h::eth_classify_mac_cmd__header__client_id, cliente as u8);
    m.escribir(en + h::eth_classify_mac_cmd__mac_msb, alta);
    m.escribir(en + h::eth_classify_mac_cmd__mac_mid, media);
    m.escribir(en + h::eth_classify_mac_cmd__mac_lsb, baja);
    o.mandar(
        r::RAMROD_CMD_ID_ETH_CLASSIFICATION_RULES,
        r::ETH_CONNECTION_TYPE,
        r::EVENT_RING_OPCODE_CLASSIFICATION_RULES,
    )
}

/// Qué deja pasar el chip hacia la primera cola (y de ahí, al reparto).
pub fn poner_modo(o: &mut Ordenes<'_>, cliente: u32, modo: Modo) -> Result<(), Fallo> {
    let c = o.c;
    if c.e1x() {
        let bit = |si: bool| (u32::from(si) << (cliente & 31)).to_le_bytes();
        let mut d = [0u8; h::MEDIDA_tstorm_eth_mac_filter_config];
        for (en, v) in [
            (h::tstorm_eth_mac_filter_config__ucast_drop_all, modo == Modo::Nada),
            (h::tstorm_eth_mac_filter_config__mcast_drop_all, modo == Modo::Nada),
            (
                h::tstorm_eth_mac_filter_config__mcast_accept_all,
                matches!(modo, Modo::TodosLosGrupos | Modo::Promiscuo),
            ),
            (h::tstorm_eth_mac_filter_config__bcast_accept_all, modo != Modo::Nada),
            (h::tstorm_eth_mac_filter_config__unmatched_unicast, modo == Modo::Promiscuo),
        ] {
            d[en..en + 4].copy_from_slice(&bit(v));
        }
        escribir_bytes(c, r::BAR_TSTRORM_INTMEM + o.mc.iro(206).en(c.pfid), &d);
        return Ok(());
    }
    let mut envio = r::ETH_FILTER_RULES_CMD_UCAST_DROP_ALL | r::ETH_FILTER_RULES_CMD_MCAST_DROP_ALL;
    let mut recepcion = envio;
    if modo != Modo::Nada {
        envio = r::ETH_FILTER_RULES_CMD_BCAST_ACCEPT_ALL | r::ETH_FILTER_RULES_CMD_ACCEPT_ANY_VLAN;
        if modo != Modo::Normal {
            envio |= r::ETH_FILTER_RULES_CMD_MCAST_ACCEPT_ALL;
        }
        recepcion = envio;
        if modo == Modo::Promiscuo {
            recepcion |= r::ETH_FILTER_RULES_CMD_UCAST_ACCEPT_UNMATCHED;
        }
    }
    let m = o.lenta.datos(h::MEDIDA_eth_filter_rules_ramrod_data);
    m.escribir(DATOS + h::eth_filter_rules_ramrod_data__header__rule_cnt, 2u8);
    for (i, (sentido, estado)) in
        [(r::ETH_FILTER_RULES_CMD_TX_CMD, envio), (r::ETH_FILTER_RULES_CMD_RX_CMD, recepcion)].into_iter().enumerate()
    {
        let en = DATOS + h::eth_filter_rules_ramrod_data__rules + i * h::MEDIDA_eth_filter_rules_cmd;
        m.escribir(en + h::eth_filter_rules_cmd__cmd_general_data, sentido as u8);
        m.escribir(en + h::eth_filter_rules_cmd__func_id, c.pfid as u8);
        m.escribir(en + h::eth_filter_rules_cmd__client_id, cliente as u8);
        m.escribir(en + h::eth_filter_rules_cmd__state, estado as u16);
    }
    o.mandar(r::RAMROD_CMD_ID_ETH_FILTER_RULES, r::ETH_CONNECTION_TYPE, r::EVENT_RING_OPCODE_FILTERS_RULES)
}

/// Reparte lo recibido entre `colas` clientes seguidos desde `cliente`, según
/// las direcciones y los puertos.
pub fn repartir(o: &mut Ordenes<'_>, cliente: u32, colas: u32, clave: &[u8; 40]) -> Result<(), Fallo> {
    let m = o.lenta.datos(h::MEDIDA_eth_rss_update_ramrod_data);
    m.escribir(DATOS + h::eth_rss_update_ramrod_data__rss_engine_id, o.c.pfid as u8);
    m.escribir(DATOS + h::eth_rss_update_ramrod_data__rss_mode, r::ETH_RSS_MODE_REGULAR as u8);
    let que = r::ETH_RSS_UPDATE_RAMROD_DATA_IPV4_CAPABILITY
        | r::ETH_RSS_UPDATE_RAMROD_DATA_IPV4_TCP_CAPABILITY
        | r::ETH_RSS_UPDATE_RAMROD_DATA_IPV6_CAPABILITY
        | r::ETH_RSS_UPDATE_RAMROD_DATA_IPV6_TCP_CAPABILITY
        | r::ETH_RSS_UPDATE_RAMROD_DATA_UPDATE_RSS_KEY;
    m.escribir(DATOS + h::eth_rss_update_ramrod_data__capabilities, que as u16);
    let entradas = r::T_ETH_INDIRECTION_TABLE_SIZE;
    m.escribir(DATOS + h::eth_rss_update_ramrod_data__rss_result_mask, (entradas - 1) as u8);
    for i in 0..entradas {
        let en = DATOS + h::eth_rss_update_ramrod_data__indirection_table + i as usize;
        m.escribir(en, (cliente + i % colas.max(1)) as u8);
    }
    for (i, b) in clave.iter().rev().enumerate() {
        m.escribir(DATOS + h::eth_rss_update_ramrod_data__rss_key + i, *b);
    }
    o.mandar(r::RAMROD_CMD_ID_ETH_RSS_UPDATE, r::ETH_CONNECTION_TYPE, r::EVENT_RING_OPCODE_RSS_UPDATE_RULES)
}
