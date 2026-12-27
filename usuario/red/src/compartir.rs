//! Compartir la conexión con los vecinos de una interfaz (el punto de acceso de
//! `wifi`, o cualquier otra interfaz ofrecida): dirección privada propia, servidor
//! DHCP (RFC 2131 y 2132) y traducción de direcciones y puertos de IPv4 (RFC 3022)
//! con los plazos y comportamientos de RFC 4787 (UDP), RFC 5382 (TCP) y RFC 5508
//! (ICMP). Son funciones de `Servicio`. Fuentes en I-119.
//!
//! # Qué promete
//! - Solo se traduce lo que llega por una interfaz compartida con origen en su red.
//! - Un extremo interno conserva su puerto externo vaya a donde vaya; de vuelta solo
//!   entra lo que viene del mismo destino y puerto a los que él mandó.
//! - Las sumas se ajustan por diferencia (RFC 1624): un paquete dañado sigue dañado.
//! - Los errores ICMP de una conexión traducida llegan a quien la abrió, también
//!   «fragmentación necesaria».
//!
//! # Lo que no hace
//! IPv6 (no reparte prefijo ni anuncia router en la interfaz compartida), abrir
//! puertos hacia adentro, ayudas para protocolos que llevan direcciones en sus datos
//! (FTP activo, SIP) ni volver por la dirección externa a otro vecino.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;

use red::protocolo::{configuracion, estado_dhcp, motivo, tipo_interfaz};
use red::trama::{
    IP_DIFUSION, Ip4, Ipv4, MAC_DIFUSION, Mac, MensajeDhcp, Udp, codigo_inalcanzable, comprobacion, construir_dhcp, construir_ethernet,
    construir_ipv4, construir_ipv4_fragmento, construir_udp, dhcp, leer_dhcp, poner_tos_ipv4, protocolo_ip, tipo_ethernet, tipo_icmp,
};

use crate::fragmentos::{Clave as ClaveFragmento, Resultado as Reensamblado};
use crate::servicio::{ConfigIp, Dhcp, Fallo, Origen, Resultado, SEGUNDO, Salida, Servicio, en_la_red};

const MASCARA: Ip4 = [255, 255, 255, 0];
/// El último byte de las direcciones que se reparten.
const PRIMERA: u8 = 10;
const ULTIMA: u8 = 250;
const ARRENDAMIENTO_S: u32 = 3600;
/// Sin servidores DNS que dar todavía, se arrienda por poco para que vuelvan a preguntar.
const ARRENDAMIENTO_SIN_DNS_S: u32 = 120;
const OFERTA_NS: i64 = 60 * SEGUNDO;
const RECHAZADA_NS: i64 = 600 * SEGUNDO;

/// Puertos externos: fuera de los efímeros propios (49152 a 65535).
const PUERTO_MENOR: u16 = 32768;
const CUANTOS_PUERTOS: u16 = 16384;
const MAX_FLUJOS: usize = 8192;
const MAX_POR_VECINO: usize = 2048;
const VIDA_UDP: i64 = 300 * SEGUNDO;
const VIDA_ICMP: i64 = 60 * SEGUNDO;
const VIDA_TCP_TRANSITORIA: i64 = 240 * SEGUNDO;
const VIDA_TCP_ESTABLECIDA: i64 = 7440 * SEGUNDO;
const ENTRE_BARRIDOS: i64 = 10 * SEGUNDO;

struct Arrendamiento {
    mac: Mac,
    ip: Ip4,
    vence: i64,
}

struct Compartida {
    interfaz: u32,
    direccion: Ip4,
    arrendamientos: Vec<Arrendamiento>,
}

/// Protocolo, dirección y puerto de dentro, dirección y puerto de fuera. En un eco
/// de ICMP el puerto de dentro es su identificador y el de fuera, 0.
type Saliente = (u8, Ip4, u16, Ip4, u16);
/// Protocolo, dirección y puerto externos, dirección y puerto del otro lado.
type Entrante = (u8, Ip4, u16, Ip4, u16);

#[derive(Clone, Copy)]
struct Flujo {
    externa: Ip4,
    puerto: u16,
    /// Id de la interfaz compartida.
    dentro: u32,
    vence: i64,
    /// TCP: se vio respuesta.
    establecida: bool,
}

#[derive(Default)]
pub struct Compartidos {
    lista: Vec<Compartida>,
    flujos: BTreeMap<Saliente, Flujo>,
    vuelta: BTreeMap<Entrante, Saliente>,
    /// (protocolo, dirección, puerto) de dentro → su puerto externo y cuántos flujos lo usan.
    puertos: BTreeMap<(u8, Ip4, u16), (u16, u32)>,
    ocupados: BTreeMap<(u8, u16), (Ip4, u16)>,
    barrido: i64,
    traducidos: u64,
    rechazados: u64,
}

impl Compartidos {
    pub fn quitar(&mut self, interfaz: u32) {
        self.lista.retain(|c| c.interfaz != interfaz);
        self.quitar_flujos(|_, f| f.dentro == interfaz);
    }

    fn quitar_flujos(&mut self, cuales: impl Fn(&Saliente, &Flujo) -> bool) {
        let fuera: Vec<Saliente> = self.flujos.iter().filter(|(k, f)| cuales(k, f)).map(|(k, _)| *k).collect();
        for k in fuera {
            self.quitar_flujo(&k);
        }
    }

    fn quitar_flujo(&mut self, k: &Saliente) {
        let Some(f) = self.flujos.remove(k) else { return };
        self.vuelta.remove(&(k.0, f.externa, f.puerto, k.3, k.4));
        let interno = (k.0, k.1, k.2);
        if let Some(p) = self.puertos.get_mut(&interno) {
            p.1 = p.1.saturating_sub(1);
            if p.1 == 0 {
                self.ocupados.remove(&(k.0, p.0));
                self.puertos.remove(&interno);
            }
        }
    }

    pub fn vencer(&mut self, ahora: i64) {
        if ahora < self.barrido {
            return;
        }
        self.barrido = ahora.saturating_add(ENTRE_BARRIDOS);
        self.quitar_flujos(|_, f| f.vence <= ahora);
    }

    pub fn proximo_plazo(&self) -> Option<i64> {
        (!self.flujos.is_empty()).then_some(self.barrido)
    }
}

// --- Sumas y puertos ------------------------------------------------------------------------------------

/// La suma nueva cuando unos bytes (de largo par) cambian por otros (RFC 1624).
fn ajustar(suma: u16, antes: &[u8], despues: &[u8]) -> u16 {
    let mut s = u32::from(!suma);
    for p in antes.chunks_exact(2) {
        s = s.wrapping_add(u32::from(!u16::from_be_bytes([p[0], p[1]])));
    }
    for p in despues.chunks_exact(2) {
        s = s.wrapping_add(u32::from(u16::from_be_bytes([p[0], p[1]])));
    }
    while s > 0xffff {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}

fn u16_en(d: &[u8], en: usize) -> Option<u16> {
    d.get(en..en + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn poner_u16(d: &mut [u8], en: usize, v: u16) {
    if let Some(b) = d.get_mut(en..en + 2) {
        b.copy_from_slice(&v.to_be_bytes());
    }
}

/// Cambia una dirección y un puerto de un segmento TCP, UDP o un eco de ICMP, y
/// ajusta su suma. `campo` es dónde va el puerto. Con un segmento cortado (el que
/// cita un error ICMP) la suma se ajusta solo si está entera.
fn reescribir(protocolo: u8, s: &mut [u8], campo: usize, puerto: u16, ip_antes: Ip4, ip_despues: Ip4) {
    let Some(antes) = u16_en(s, campo) else { return };
    poner_u16(s, campo, puerto);
    let (en, pseudo) = match protocolo {
        protocolo_ip::TCP => (16, true),
        protocolo_ip::UDP => (6, true),
        // La de ICMP no cubre las direcciones.
        _ => (2, false),
    };
    let Some(suma) = u16_en(s, en) else { return };
    if protocolo == protocolo_ip::UDP && suma == 0 {
        return;
    }
    let mut nueva = ajustar(suma, &antes.to_be_bytes(), &puerto.to_be_bytes());
    if pseudo {
        nueva = ajustar(nueva, &ip_antes, &ip_despues);
    }
    if protocolo == protocolo_ip::UDP && nueva == 0 {
        nueva = 0xffff;
    }
    poner_u16(s, en, nueva);
}

/// Los puertos de un segmento (origen y destino), o el identificador de un eco.
fn extremos(protocolo: u8, s: &[u8], eco: u8) -> Option<(u16, u16)> {
    match protocolo {
        protocolo_ip::TCP if s.len() >= 20 => Some((u16_en(s, 0)?, u16_en(s, 2)?)),
        protocolo_ip::UDP if s.len() >= 8 => Some((u16_en(s, 0)?, u16_en(s, 2)?)),
        protocolo_ip::ICMP if s.len() >= 8 && s[0] == eco => Some((u16_en(s, 4)?, 0)),
        _ => None,
    }
}

fn es_error(protocolo: u8, s: &[u8]) -> bool {
    protocolo == protocolo_ip::ICMP && s.len() >= 8 + 28 && matches!(s[0], tipo_icmp::DESTINO_INALCANZABLE | tipo_icmp::TIEMPO_EXCEDIDO)
}

/// El paquete citado por un error ICMP: el largo de su cabecera y sus direcciones.
fn citado(c: &[u8]) -> Option<(usize, u8, Ip4, Ip4)> {
    let ihl = usize::from(c.first()? & 0x0f) * 4;
    if ihl < 20 || c.len() < ihl + 8 {
        return None;
    }
    Some((ihl, c[9], c.get(12..16)?.try_into().ok()?, c.get(16..20)?.try_into().ok()?))
}

/// Cambia una dirección de la cabecera citada y rehace su suma. `en`: 12 origen, 16 destino.
fn poner_ip_citada(c: &mut [u8], ihl: usize, en: usize, ip: Ip4) {
    c[en..en + 4].copy_from_slice(&ip);
    poner_u16(c, 10, 0);
    let suma = comprobacion(&c[..ihl]);
    poner_u16(c, 10, suma);
}

fn rehacer_suma_icmp(m: &mut [u8]) {
    poner_u16(m, 2, 0);
    let suma = comprobacion(m);
    poner_u16(m, 2, suma);
}

impl Servicio {
    pub(crate) fn es_compartida(&self, idx: usize) -> bool {
        let id = self.interfaces[idx].id;
        self.compartidos.lista.iter().any(|c| c.interfaz == id)
    }

    pub(crate) fn op_compartir(&mut self, clave: u64, interfaz: u32, si: bool) -> Resultado {
        let idx = self.indice_de(interfaz).ok_or(Fallo::Motivo(motivo::INTERFAZ_INEXISTENTE))?;
        let i = &self.interfaces[idx];
        if i.tipo != tipo_interfaz::OFRECIDA {
            return Err(Fallo::Sistema(biblioteca::Error::NoSoportado));
        }
        if clave != i.ofrecida_por && clave != self.clave_inicial {
            return Err(Fallo::Sistema(biblioteca::Error::SinDerechos));
        }
        if !si {
            if self.es_compartida(idx) {
                self.compartidos.quitar(interfaz);
                self.descartar_direccion(idx);
                self.interfaces[idx].configuracion = configuracion::NINGUNA;
                self.dhcp_iniciar(idx);
            }
            return Ok(Some(Salida::default()));
        }
        let direccion = match self.compartidos.lista.iter().find(|c| c.interfaz == interfaz) {
            Some(c) => c.direccion,
            None => {
                // Una red privada que no choque con las que ya se tienen.
                let libre = (0..=255u8).map(|n| [10, 42, n, 1]).find(|d| {
                    !self.interfaces.iter().any(|i| {
                        i.config.as_ref().is_some_and(|c| {
                            let m = if u32::from_be_bytes(c.mascara) < u32::from_be_bytes(MASCARA) { c.mascara } else { MASCARA };
                            en_la_red(&c.direccion, &m, d)
                        })
                    })
                });
                let direccion = libre.ok_or(Fallo::Motivo(motivo::LIMITE))?;
                self.compartidos.lista.push(Compartida { interfaz, direccion, arrendamientos: Vec::new() });
                self.descartar_direccion(idx);
                let config = ConfigIp {
                    direccion,
                    mascara: MASCARA,
                    puerta: [0; 4],
                    dns: Vec::new(),
                    dominios: Vec::new(),
                    ntp: Vec::new(),
                    servidor: [0; 4],
                    hasta: 0,
                };
                self.poner_direccion(idx, config, configuracion::FIJA);
                self.interfaces[idx].dhcp = Dhcp::nuevo(estado_dhcp::NINGUNO);
                self.interfaces[idx].anotar(format!("compartida: {}/24, reparte direcciones y traduce", red::cliente::texto_ip(&direccion)));
                direccion
            }
        };
        let respuesta = red::protocolo::Respuesta { a: u64::from(u32::from_be_bytes(direccion)), ..Default::default() };
        Ok(Some(Salida { respuesta, ..Salida::default() }))
    }

    pub(crate) fn detalle_compartidos(&self) -> String {
        let c = &self.compartidos;
        let mut t = format!(
            "conexión compartida: {} interfaces, {} flujos, {} paquetes traducidos, {} rechazados\n",
            c.lista.len(),
            c.flujos.len(),
            c.traducidos,
            c.rechazados
        );
        for l in &c.lista {
            for a in &l.arrendamientos {
                t.push_str(&format!("  interfaz {}: {} a {}\n", l.interfaz, red::cliente::texto_ip(&a.ip), red::cliente::texto_mac(&a.mac)));
            }
        }
        t
    }

    // --- Servidor DHCP -----------------------------------------------------------------------------------

    pub(crate) fn servir_dhcp(&mut self, idx: usize, u: &Udp<'_>) {
        let Ok(m) = leer_dhcp(u.carga) else {
            self.interfaces[idx].est.descartadas += 1;
            return;
        };
        // No hay relevos: la interfaz compartida es el enlace entero.
        if m.op != dhcp::PETICION || m.giaddr != [0; 4] || m.chaddr == [0; 6] {
            return;
        }
        let ahora = monotonico();
        let id = self.interfaces[idx].id;
        let Some(n) = self.compartidos.lista.iter().position(|c| c.interfaz == id) else { return };
        let propia = self.compartidos.lista[n].direccion;
        let dns: Vec<Ip4> = self.calcular_dns().iter().map(|d| d.direccion).filter(|d| d[0] != 127 && *d != propia).take(3).collect();
        let c = &mut self.compartidos.lista[n];
        c.arrendamientos.retain(|a| a.vence > ahora);
        let de_la_red = |ip: &Ip4| ip[..3] == propia[..3] && (PRIMERA..=ULTIMA).contains(&ip[3]);
        let libre = |c: &Compartida, ip: &Ip4| !c.arrendamientos.iter().any(|a| a.ip == *ip && a.mac != m.chaddr);
        let suya = c.arrendamientos.iter().find(|a| a.mac == m.chaddr).map(|a| a.ip);
        let pedida = m.ip_pedida.or((m.ciaddr != [0; 4]).then_some(m.ciaddr));
        let (tipo, ip) = match m.tipo {
            dhcp::tipo::DISCOVER => {
                let ip = suya
                    .or_else(|| pedida.filter(|p| de_la_red(p) && libre(c, p)))
                    .or_else(|| (PRIMERA..=ULTIMA).map(|k| [propia[0], propia[1], propia[2], k]).find(|p| libre(c, p)));
                let Some(ip) = ip else {
                    self.interfaces[idx].anotar(String::from("DHCP: no quedan direcciones que repartir"));
                    return;
                };
                if suya.is_none() {
                    c.arrendamientos.push(Arrendamiento { mac: m.chaddr, ip, vence: ahora + OFERTA_NS });
                }
                (dhcp::tipo::OFFER, ip)
            }
            dhcp::tipo::REQUEST => {
                // Eligió a otro servidor: se suelta lo que se le había ofrecido.
                if m.servidor.is_some_and(|s| s != propia) {
                    c.arrendamientos.retain(|a| a.mac != m.chaddr);
                    return;
                }
                match pedida.filter(|p| de_la_red(p) && libre(c, p)) {
                    Some(ip) => {
                        c.arrendamientos.retain(|a| a.mac != m.chaddr);
                        let segundos = if dns.is_empty() { ARRENDAMIENTO_SIN_DNS_S } else { ARRENDAMIENTO_S };
                        c.arrendamientos.push(Arrendamiento { mac: m.chaddr, ip, vence: ahora + i64::from(segundos) * SEGUNDO });
                        (dhcp::tipo::ACK, ip)
                    }
                    None => (dhcp::tipo::NAK, [0; 4]),
                }
            }
            dhcp::tipo::DECLINE => {
                // La usa otro: no se vuelve a dar por un rato.
                if let Some(ip) = m.ip_pedida.filter(de_la_red) {
                    c.arrendamientos.retain(|a| a.mac != m.chaddr && a.ip != ip);
                    c.arrendamientos.push(Arrendamiento { mac: [0; 6], ip, vence: ahora + RECHAZADA_NS });
                }
                return;
            }
            dhcp::tipo::RELEASE => {
                c.arrendamientos.retain(|a| a.mac != m.chaddr || a.ip != m.ciaddr);
                return;
            }
            dhcp::tipo::INFORM => (dhcp::tipo::ACK, [0; 4]),
            _ => return,
        };
        let segundos = if dns.is_empty() { ARRENDAMIENTO_SIN_DNS_S } else { ARRENDAMIENTO_S };
        let mut r = MensajeDhcp {
            op: dhcp::RESPUESTA,
            xid: m.xid,
            difusion: m.difusion,
            chaddr: m.chaddr,
            yiaddr: ip,
            tipo,
            servidor: Some(propia),
            ..MensajeDhcp::default()
        };
        if tipo != dhcp::tipo::NAK {
            r.ciaddr = m.ciaddr;
            r.mascara = Some(MASCARA);
            r.routers = alloc::vec![propia];
            r.dns = dns;
            if m.tipo != dhcp::tipo::INFORM {
                r.arrendamiento = Some(segundos);
                r.t1 = Some(segundos / 2);
                r.t2 = Some(segundos / 8 * 7);
            }
        }
        // RFC 2131 4.1: a quien ya tiene dirección, a ella; si pide difusión o es un
        // rechazo, por difusión; si no, a su MAC con la dirección que se le da.
        let destino = if tipo == dhcp::tipo::NAK || (m.ciaddr == [0; 4] && (m.difusion || ip == [0; 4])) {
            IP_DIFUSION
        } else if m.ciaddr != [0; 4] {
            m.ciaddr
        } else {
            ip
        };
        let udp = construir_udp(&propia, &destino, dhcp::PUERTO_SERVIDOR, dhcp::PUERTO_CLIENTE, &construir_dhcp(&r));
        let id_ip = self.siguiente_id_ip();
        let paquete = construir_ipv4(&propia, &destino, protocolo_ip::UDP, 64, id_ip, &udp);
        let mac_propia = self.interfaces[idx].mac;
        let mac = if destino == IP_DIFUSION { MAC_DIFUSION } else { m.chaddr };
        if let Err(e) = self.enviar_trama(idx, construir_ethernet(&mac, &mac_propia, tipo_ethernet::IPV4, &paquete)) {
            self.interfaces[idx].anotar(format!("DHCP: no se pudo contestar a {}: motivo {}", red::cliente::texto_mac(&m.chaddr), e));
        }
    }

    // --- Traducción --------------------------------------------------------------------------------------

    /// Manda un paquete ya traducido, partiéndolo si hace falta. `false` si no cabe y
    /// pide no fragmentar.
    fn emitir4(&mut self, salida: usize, salto: Ip4, ip: &Ipv4<'_>, origen: Ip4, destino: Ip4, datos: &[u8]) -> bool {
        let mtu = usize::from(self.interfaces[salida].mtu);
        let ttl = ip.ttl.saturating_sub(1);
        if 20 + datos.len() <= mtu {
            let mut p = construir_ipv4_fragmento(&origen, &destino, ip.protocolo, ttl, ip.identificacion, ip.no_fragmentar, false, 0, datos);
            poner_tos_ipv4(&mut p, ip.tos);
            let _ = self.enviar_ip(salida, salto, false, p, Origen::Ninguno);
            return true;
        }
        let por_trozo = (mtu.saturating_sub(20) / 8) * 8;
        if ip.no_fragmentar || por_trozo == 0 {
            return false;
        }
        let identificacion = self.siguiente_id_ip();
        let mut pos = 0;
        while pos < datos.len() {
            let fin = (pos + por_trozo).min(datos.len());
            let mas = fin < datos.len();
            let mut f = construir_ipv4_fragmento(&origen, &destino, ip.protocolo, ttl, identificacion, false, mas, (pos / 8) as u16, &datos[pos..fin]);
            poner_tos_ipv4(&mut f, ip.tos);
            let _ = self.enviar_ip(salida, salto, false, f, Origen::Ninguno);
            pos = fin;
        }
        true
    }

    /// El puerto externo de un extremo interno: el que ya tiene o uno libre.
    fn puerto_externo(&mut self, protocolo: u8, ip: Ip4, puerto: u16) -> Option<u16> {
        if let Some(p) = self.compartidos.puertos.get_mut(&(protocolo, ip, puerto)) {
            p.1 = p.1.saturating_add(1);
            return Some(p.0);
        }
        let desde = (self.tcp.azar.u32() % u32::from(CUANTOS_PUERTOS)) as u16;
        let libre = (0..CUANTOS_PUERTOS).map(|k| PUERTO_MENOR + (desde.wrapping_add(k) % CUANTOS_PUERTOS)).find(|p| {
            !self.compartidos.ocupados.contains_key(&(protocolo, *p)) && !(protocolo == protocolo_ip::UDP && self.sockets.iter().any(|s| s.puerto == *p))
        })?;
        self.compartidos.ocupados.insert((protocolo, libre), (ip, puerto));
        self.compartidos.puertos.insert((protocolo, ip, puerto), (libre, 1));
        Some(libre)
    }

    /// El flujo de un paquete que sale, creándolo si es nuevo.
    fn flujo_de(&mut self, k: Saliente, externa: Ip4, dentro: u32, banderas: u8, ahora: i64) -> Option<u16> {
        if self.compartidos.flujos.get(&k).is_some_and(|f| f.externa != externa) {
            // La conexión de salida cambió de dirección: lo de antes ya no vale.
            self.compartidos.quitar_flujo(&k);
        }
        if !self.compartidos.flujos.contains_key(&k) {
            if self.compartidos.flujos.len() >= MAX_FLUJOS {
                self.compartidos.barrido = 0;
                self.compartidos.vencer(ahora);
            }
            if self.compartidos.flujos.len() >= MAX_FLUJOS || self.compartidos.flujos.keys().filter(|x| x.1 == k.1).count() >= MAX_POR_VECINO {
                return None;
            }
            let puerto = self.puerto_externo(k.0, k.1, k.2)?;
            if self.compartidos.flujos.is_empty() {
                self.compartidos.barrido = ahora + ENTRE_BARRIDOS;
            }
            self.compartidos.vuelta.insert((k.0, externa, puerto, k.3, k.4), k);
            self.compartidos.flujos.insert(k, Flujo { externa, puerto, dentro, vence: ahora, establecida: false });
        }
        let f = self.compartidos.flujos.get_mut(&k)?;
        f.vence = ahora + vida(k.0, f.establecida, banderas);
        Some(f.puerto)
    }

    /// Un paquete de una interfaz compartida que no es para su dirección.
    pub(crate) fn traducir_salida(&mut self, idx: usize, paquete: &[u8], ip: &Ipv4<'_>) {
        let id = self.interfaces[idx].id;
        let Some(propia) = self.compartidos.lista.iter().find(|c| c.interfaz == id).map(|c| c.direccion) else { return };
        let (o, d) = (ip.origen, ip.destino);
        if !en_la_red(&propia, &MASCARA, &o) || d[0] >= 224 || d == IP_DIFUSION || d == [0; 4] || d[0] == 127 {
            self.interfaces[idx].est.descartadas += 1;
            return;
        }
        // Los puertos van solo en el primer fragmento: se arma entero antes.
        let armado;
        let mut entero = *ip;
        if ip.fragmentado {
            let ahora = monotonico();
            let clave = ClaveFragmento::v4(o, d, ip.protocolo, ip.identificacion);
            match self.reensamblador.agregar(ahora, clave, ip.desplazamiento, ip.mas_fragmentos, ip.carga) {
                Reensamblado::Incompleto => return,
                Reensamblado::Descartado(_) => {
                    self.interfaces[idx].est.descartadas += 1;
                    return;
                }
                Reensamblado::Completo(datos) => {
                    armado = datos;
                    entero = Ipv4 { fragmentado: false, mas_fragmentos: false, desplazamiento: 0, no_fragmentar: false, carga: &armado, ..*ip };
                }
            }
        }
        let ip = &entero;
        // A otra dirección de esta máquina: se entrega aquí.
        if self.es_local(&d) {
            self.despachar_ip(idx, [0; 6], ip);
            return;
        }
        if ip.ttl <= 1 {
            self.error4(idx, paquete, ip, tipo_icmp::TIEMPO_EXCEDIDO, 0, [0; 4]);
            return;
        }
        let Ok((salida, salto)) = self.ruta_para(d, 0) else {
            self.error4(idx, paquete, ip, tipo_icmp::DESTINO_INALCANZABLE, codigo_inalcanzable::RED, [0; 4]);
            return;
        };
        if salida == idx {
            return;
        }
        let mtu = usize::from(self.interfaces[salida].mtu).min(65535) as u16;
        let mut resto = [0u8; 4];
        resto[2..].copy_from_slice(&mtu.to_be_bytes());
        let mut datos = ip.carga.to_vec();
        // Entre dos interfaces compartidas no hay nada que traducir.
        let origen = if self.es_compartida(salida) {
            o
        } else {
            let Some(externa) = self.interfaces[salida].config.as_ref().map(|c| c.direccion) else { return };
            if es_error(ip.protocolo, &datos) {
                // El vecino avisa de un error sobre algo que le llegó traducido.
                if !self.traducir_error_saliente(&mut datos, externa) {
                    return;
                }
            } else {
                let Some((po, pd)) = extremos(ip.protocolo, &datos, tipo_icmp::SOLICITUD_ECO) else {
                    self.compartidos.rechazados += 1;
                    return;
                };
                let banderas = if ip.protocolo == protocolo_ip::TCP { datos[13] } else { 0 };
                let Some(puerto) = self.flujo_de((ip.protocolo, o, po, d, pd), externa, id, banderas, monotonico()) else {
                    self.compartidos.rechazados += 1;
                    return;
                };
                let campo = if ip.protocolo == protocolo_ip::ICMP { 4 } else { 0 };
                reescribir(ip.protocolo, &mut datos, campo, puerto, o, externa);
            }
            externa
        };
        self.compartidos.traducidos = self.compartidos.traducidos.wrapping_add(1);
        if !self.emitir4(salida, salto, ip, origen, d, &datos) {
            self.error4(idx, paquete, ip, tipo_icmp::DESTINO_INALCANZABLE, codigo_inalcanzable::FRAGMENTACION, resto);
        }
    }

    /// Un error que un vecino manda sobre un paquete traducido: lo citado vuelve a
    /// ser como salió. `false` si no es de ningún flujo.
    fn traducir_error_saliente(&mut self, mensaje: &mut [u8], externa: Ip4) -> bool {
        let c = &mut mensaje[8..];
        let Some((ihl, protocolo, remoto, interna)) = citado(c) else { return false };
        let Some((pr, pi)) = extremos(protocolo, &c[ihl..], tipo_icmp::RESPUESTA_ECO) else {
            // Un segmento TCP citado trae solo sus primeros 8 bytes.
            let (Some(pr), Some(pi)) = (u16_en(c, ihl), u16_en(c, ihl + 2)) else { return false };
            return self.citado_saliente(mensaje, ihl, protocolo, (remoto, pr), (interna, pi), externa);
        };
        self.citado_saliente(mensaje, ihl, protocolo, (remoto, pr), (interna, pi), externa)
    }

    fn citado_saliente(&mut self, mensaje: &mut [u8], ihl: usize, protocolo: u8, remoto: (Ip4, u16), interno: (Ip4, u16), externa: Ip4) -> bool {
        let (interno_puerto, remoto_puerto) = if protocolo == protocolo_ip::ICMP { (remoto.1, 0) } else { (interno.1, remoto.1) };
        let Some(f) = self.compartidos.flujos.get(&(protocolo, interno.0, interno_puerto, remoto.0, remoto_puerto)) else { return false };
        let puerto = f.puerto;
        let c = &mut mensaje[8..];
        poner_ip_citada(c, ihl, 16, externa);
        let campo = if protocolo == protocolo_ip::ICMP { 4 } else { 2 };
        reescribir(protocolo, &mut c[ihl..], campo, puerto, interno.0, externa);
        rehacer_suma_icmp(mensaje);
        true
    }

    /// Lo que llega a la dirección propia y es la vuelta de un flujo traducido.
    /// `true` si era suyo.
    pub(crate) fn traducir_entrada(&mut self, idx: usize, ip: &Ipv4<'_>) -> bool {
        if self.compartidos.vuelta.is_empty() || self.es_compartida(idx) {
            return false;
        }
        if !self.interfaces[idx].config.as_ref().is_some_and(|c| c.direccion == ip.destino) {
            return false;
        }
        let ahora = monotonico();
        let externa = ip.destino;
        let mut datos = ip.carga.to_vec();
        let (dentro, destino) = if es_error(ip.protocolo, &datos) {
            let c = &mut datos[8..];
            let Some((ihl, protocolo, origen, remoto)) = citado(c) else { return false };
            if origen != externa {
                return false;
            }
            let (pe, pr) = if protocolo == protocolo_ip::ICMP {
                let Some(pe) = u16_en(c, ihl + 4) else { return false };
                (pe, 0)
            } else {
                let (Some(pe), Some(pr)) = (u16_en(c, ihl), u16_en(c, ihl + 2)) else { return false };
                (pe, pr)
            };
            let Some(k) = self.compartidos.vuelta.get(&(protocolo, externa, pe, remoto, pr)).copied() else { return false };
            let Some(f) = self.compartidos.flujos.get(&k) else { return false };
            let dentro = f.dentro;
            poner_ip_citada(c, ihl, 12, k.1);
            let campo = if protocolo == protocolo_ip::ICMP { 4 } else { 0 };
            reescribir(protocolo, &mut c[ihl..], campo, k.2, externa, k.1);
            rehacer_suma_icmp(&mut datos);
            (dentro, k.1)
        } else {
            let Some((po, pd)) = extremos(ip.protocolo, &datos, tipo_icmp::RESPUESTA_ECO) else { return false };
            let (externo, remoto) = if ip.protocolo == protocolo_ip::ICMP { (po, 0) } else { (pd, po) };
            let Some(k) = self.compartidos.vuelta.get(&(ip.protocolo, externa, externo, ip.origen, remoto)).copied() else { return false };
            let banderas = if ip.protocolo == protocolo_ip::TCP { datos[13] } else { 0 };
            let Some(f) = self.compartidos.flujos.get_mut(&k) else { return false };
            f.establecida = true;
            f.vence = ahora + vida(k.0, true, banderas);
            let dentro = f.dentro;
            let campo = if ip.protocolo == protocolo_ip::ICMP { 4 } else { 2 };
            reescribir(ip.protocolo, &mut datos, campo, k.2, externa, k.1);
            (dentro, k.1)
        };
        let Some(salida) = self.indice_de(dentro) else { return false };
        if ip.ttl <= 1 {
            return true;
        }
        self.compartidos.traducidos = self.compartidos.traducidos.wrapping_add(1);
        if !self.emitir4(salida, destino, ip, ip.origen, destino, &datos) {
            // No cabe hacia el vecino y pide no fragmentar: se le dice a quien lo mandó.
            let mtu = usize::from(self.interfaces[salida].mtu).min(65535) as u16;
            let mut resto = [0u8; 4];
            resto[2..].copy_from_slice(&mtu.to_be_bytes());
            let mut original = construir_ipv4(&ip.origen, &externa, ip.protocolo, ip.ttl, ip.identificacion, ip.carga);
            original.truncate(28);
            self.error4(idx, &original, ip, tipo_icmp::DESTINO_INALCANZABLE, codigo_inalcanzable::FRAGMENTACION, resto);
        }
        true
    }
}

/// Cuánto más vive un flujo después de un paquete.
fn vida(protocolo: u8, establecida: bool, banderas: u8) -> i64 {
    use red::trama::banderas_tcp::{FIN, RST};
    match protocolo {
        protocolo_ip::TCP if establecida && banderas & (FIN | RST) == 0 => VIDA_TCP_ESTABLECIDA,
        protocolo_ip::TCP => VIDA_TCP_TRANSITORIA,
        protocolo_ip::UDP => VIDA_UDP,
        _ => VIDA_ICMP,
    }
}
