//! Un módem entrega paquetes IP sueltos y `red` habla Ethernet y se configura
//! sola (DHCP, anuncios de router). Esto hace de router del otro lado: contesta
//! ARP, da por DHCP lo que la red celular asignó, anuncia el prefijo IPv6 y
//! pone o quita la cabecera Ethernet.

use alloc::vec::Vec;

use red::trama::{self, Arp, Mac, MensajeDhcp, dhcp, operacion_arp, protocolo_ip, tipo_ethernet};
use red::trama::Ip6;
use red::trama6::{self, InfoPrefijo, proto6, tipo_icmp6};

use crate::tipos::ConfigIp;

/// La dirección de enlace local con que se presenta el router.
const ROUTER6: Ip6 = trama6::ip6([0xfe80, 0, 0, 0, 0, 0, 0, 1]);
/// Lo que dura lo que se entrega: se renueva solo.
const VIGENCIA_S: u32 = 3600;

/// Qué se hace con una trama que `red` quiere sacar.
pub enum Salida {
    /// Va al módem como paquete IP.
    AlModem(Vec<u8>),
    /// Se contesta aquí mismo.
    Respuesta(Vec<u8>),
    Nada,
}

pub struct Puente {
    /// La MAC de la interfaz que se ofrece y la del router que se finge.
    pub mac: Mac,
    router: Mac,
    config: ConfigIp,
}

impl Puente {
    /// `semilla` distingue un módem de otro: las direcciones son locales.
    pub fn nuevo(semilla: u32, config: ConfigIp) -> Puente {
        let s = semilla.to_be_bytes();
        Puente { mac: [0x02, 0x6d, s[1], s[2], s[3], 0x01], router: [0x02, 0x6d, s[1], s[2], s[3], 0x02], config }
    }

    /// La red cambió las direcciones.
    pub fn configurar(&mut self, config: ConfigIp) {
        self.config = config;
    }

    pub fn config(&self) -> &ConfigIp {
        &self.config
    }

    fn trama(&self, destino: &Mac, tipo: u16, carga: &[u8]) -> Vec<u8> {
        trama::construir_ethernet(destino, &self.router, tipo, carga)
    }

    /// Un paquete que llegó del módem, como trama para `red`.
    pub fn entrante(&self, paquete: &[u8]) -> Option<Vec<u8>> {
        let tipo = match paquete.first()? >> 4 {
            4 => tipo_ethernet::IPV4,
            6 => tipo_ethernet::IPV6,
            _ => return None,
        };
        Some(self.trama(&self.mac, tipo, paquete))
    }

    /// Una trama que `red` manda.
    pub fn saliente(&self, t: &[u8]) -> Salida {
        let Ok(e) = trama::leer_ethernet(t) else { return Salida::Nada };
        match e.tipo {
            tipo_ethernet::ARP => self.arp(e.carga),
            tipo_ethernet::IPV4 => self.ipv4(e.carga),
            tipo_ethernet::IPV6 => self.ipv6(e.carga),
            _ => Salida::Nada,
        }
    }

    fn arp(&self, carga: &[u8]) -> Salida {
        let Ok(a) = trama::leer_arp(carga) else { return Salida::Nada };
        let propia = self.config.v4.as_ref().map(|c| c.direccion);
        // La propia se deja sin contestar: así no parece repetida.
        if a.operacion != operacion_arp::SOLICITUD || Some(a.ip_destino) == propia || a.ip_origen == a.ip_destino {
            return Salida::Nada;
        }
        let r = Arp {
            operacion: operacion_arp::RESPUESTA,
            mac_origen: self.router,
            ip_origen: a.ip_destino,
            mac_destino: a.mac_origen,
            ip_destino: a.ip_origen,
        };
        Salida::Respuesta(self.trama(&a.mac_origen, tipo_ethernet::ARP, &trama::construir_arp(&r)))
    }

    fn ipv4(&self, carga: &[u8]) -> Salida {
        let Ok(p) = trama::leer_ipv4(carga) else { return Salida::Nada };
        if p.protocolo == protocolo_ip::UDP
            && let Ok(u) = trama::leer_udp(&p.origen, &p.destino, p.carga)
            && u.puerto_destino == dhcp::PUERTO_SERVIDOR
        {
            return self.dhcp(u.carga);
        }
        if self.config.v4.is_none() || p.destino == [0xff; 4] || p.destino[0] >= 224 {
            return Salida::Nada;
        }
        Salida::AlModem(carga.to_vec())
    }

    fn dhcp(&self, carga: &[u8]) -> Salida {
        let (Ok(m), Some(c)) = (trama::leer_dhcp(carga), self.config.v4.as_ref()) else { return Salida::Nada };
        let tipo = match m.tipo {
            dhcp::tipo::DISCOVER => dhcp::tipo::OFFER,
            dhcp::tipo::REQUEST => {
                // Si pide otra que la de ahora, que empiece de nuevo.
                if m.ip_pedida.is_some_and(|d| d != c.direccion) || (m.ciaddr != [0; 4] && m.ciaddr != c.direccion) {
                    dhcp::tipo::NAK
                } else {
                    dhcp::tipo::ACK
                }
            }
            dhcp::tipo::INFORM => dhcp::tipo::ACK,
            _ => return Salida::Nada,
        };
        // Sin puerta propia se usa otra dirección cualquiera: el ARP la contesta.
        let puerta = if c.puerta != [0; 4] && c.puerta != c.direccion {
            c.puerta
        } else {
            let mut p = c.direccion;
            p[3] ^= 1;
            p
        };
        let mut r = MensajeDhcp {
            op: dhcp::RESPUESTA,
            xid: m.xid,
            chaddr: m.chaddr,
            tipo,
            servidor: Some(puerta),
            ..MensajeDhcp::default()
        };
        if tipo != dhcp::tipo::NAK {
            let prefijo = u32::from(c.prefijo.min(32));
            r.yiaddr = c.direccion;
            r.mascara = Some(u32::MAX.checked_shl(32 - prefijo).unwrap_or(0).to_be_bytes());
            r.routers = alloc::vec![puerta];
            r.dns = c.dns.clone();
            r.arrendamiento = Some(VIGENCIA_S);
        }
        let destino = if tipo == dhcp::tipo::NAK { [0xff; 4] } else { c.direccion };
        let udp = trama::construir_udp(&puerta, &destino, dhcp::PUERTO_SERVIDOR, dhcp::PUERTO_CLIENTE, &trama::construir_dhcp(&r));
        let ip = trama::construir_ipv4(&puerta, &destino, protocolo_ip::UDP, 64, 0, &udp);
        Salida::Respuesta(self.trama(&m.chaddr, tipo_ethernet::IPV4, &ip))
    }

    /// El anuncio de router con el prefijo y los DNS de la red celular.
    pub fn anuncio(&self) -> Option<Vec<u8>> {
        let c = self.config.v6.as_ref()?;
        // Una dirección solo de enlace local no trae prefijo: la red lo anuncia.
        if trama6::es_enlace_local(&c.direccion) {
            return None;
        }
        // Tiempos de alcance y de repetición sin decir.
        let mut cuerpo = alloc::vec![0u8; 8];
        cuerpo.extend_from_slice(&trama6::opcion_enlace(trama6::opcion_nd::ENLACE_ORIGEN, &self.router));
        cuerpo.extend_from_slice(&trama6::opcion_prefijo(&InfoPrefijo {
            prefijo: trama6::aplicar_prefijo(&c.direccion, 64),
            largo: 64,
            en_enlace: false,
            autonomo: true,
            valido_s: VIGENCIA_S,
            preferido_s: VIGENCIA_S,
        }));
        if let Some(m) = self.config.mtu {
            cuerpo.extend_from_slice(&trama6::opcion_mtu(u32::from(m)));
        }
        if !c.dns.is_empty() {
            cuerpo.extend_from_slice(&trama6::opcion_rdnss(VIGENCIA_S, &c.dns));
        }
        let vida = (VIGENCIA_S as u16).to_be_bytes();
        let icmp = trama6::construir_icmp6(&ROUTER6, &trama6::TODOS_NODOS, tipo_icmp6::ANUNCIO_ROUTER, 0, [64, 0, vida[0], vida[1]], &cuerpo);
        let ip = trama6::construir_ipv6(&ROUTER6, &trama6::TODOS_NODOS, proto6::ICMP6, 255, 0, 0, &icmp);
        Some(self.trama(&trama6::mac_de_grupo(&trama6::TODOS_NODOS), tipo_ethernet::IPV6, &ip))
    }

    fn ipv6(&self, carga: &[u8]) -> Salida {
        let Ok(p) = trama6::leer_ipv6(carga) else { return Salida::Nada };
        if p.siguiente == proto6::ICMP6
            && let Ok(m) = trama6::leer_icmp6(&p.origen, &p.destino, p.carga)
        {
            match m.tipo {
                tipo_icmp6::SOLICITUD_ROUTER => return self.anuncio().map_or(Salida::Nada, Salida::Respuesta),
                tipo_icmp6::SOLICITUD_VECINO => return self.vecino(&p.origen, m.carga),
                _ => {}
            }
        }
        // Lo de grupo es del enlace (MLD y demás): la red celular no lo quiere.
        if self.config.v6.is_none() || trama6::es_multicast(&p.destino) {
            return Salida::Nada;
        }
        Salida::AlModem(carga.to_vec())
    }

    /// Todo vecino es el router, salvo la comprobación de dirección repetida.
    fn vecino(&self, origen: &Ip6, carga: &[u8]) -> Salida {
        let Some(buscada) = carga.get(..16).and_then(|b| <Ip6>::try_from(b).ok()) else { return Salida::Nada };
        if trama6::es_no_especificada(origen) {
            return Salida::Nada;
        }
        let mut cuerpo = buscada.to_vec();
        cuerpo.extend_from_slice(&trama6::opcion_enlace(trama6::opcion_nd::ENLACE_DESTINO, &self.router));
        // Banderas: router, respuesta a una solicitud y reemplazar.
        let icmp = trama6::construir_icmp6(&buscada, origen, tipo_icmp6::ANUNCIO_VECINO, 0, [0xe0, 0, 0, 0], &cuerpo);
        let ip = trama6::construir_ipv6(&buscada, origen, proto6::ICMP6, 255, 0, 0, &icmp);
        Salida::Respuesta(self.trama(&self.mac, tipo_ethernet::IPV6, &ip))
    }
}
