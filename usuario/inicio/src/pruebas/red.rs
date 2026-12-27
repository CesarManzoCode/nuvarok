//! Red en modo usuario: lanza el servicio `red` del paquete de arranque con
//! `biblioteca::lanzar` (como programa propio o, si su Ethernet comparte grupo
//! de aislamiento con otros manejadores, dentro del `anfitrion`; ver
//! `manejadores`) y lo ejercita por su canal.
//!
//! - **La Ethernet de la máquina** (`con_la_ethernet`): muestra las interfaces,
//!   la versión del chip, la MAC, el modo de interrupción y el estado del
//!   enlace. Sin cable el manejador debe haber arrancado igual y decir «sin
//!   enlace»; con cable pide dirección por DHCP y hace ping a la puerta de
//!   enlace.
//! - **Una interfaz externa simulada**: esta prueba le entrega al servicio
//!   una interfaz por el canal de tramas (el mismo mecanismo que usará el
//!   manejador RNDIS del teléfono) y hace de «el otro lado» de la red: el
//!   servidor DHCP, la puerta de enlace que contesta ARP y eco, y un par UDP.
//!   Así se prueba toda la pila sin cable: DHCP completo (DISCOVER, OFFER,
//!   REQUEST, ACK), rutas, DNS, ARP, eco en los dos sentidos, sockets UDP con
//!   su suma de comprobación, dirección fija, caída y vuelta del enlace y
//!   retiro de la interfaz.
//! - **TCP** (`tcp` y `tcp_extras`): bucle local, conexiones contra el par
//!   simulado, cookies, fragmentos, TLP, RACK, ECN y el MTU sin ICMP.
//!
//! - **IPv6** (`ipv6`): `::1`, enlace local con DAD y MLDv2, SLAAC, NDP, ICMPv6,
//!   fragmentos y extensiones, UDP y TCP sobre IPv6, DNS, DHCPv6 y la red real.
//!
//! Nunca escribe ni lee ningún disco. Las tramas simuladas salen solo por el
//! canal de la interfaz externa: nada de lo que se envía aquí llega a la red
//! real.

mod ipv6;
mod tcp;
mod tcp_extras;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::hilo;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error};

use red::cliente::{texto_ip, texto_mac};
use red::protocolo::{InfoInterfaz, MAX_CARGA_UDP, MAX_CARGA_UDP_FRAGMENTADA, NOMBRE_CANAL, configuracion, estado_dhcp, evento, tipo_interfaz};
use red::trama::{
    Arp, IP_DIFUSION, MAC_DIFUSION, Mac, MensajeDhcp, construir_arp, construir_dhcp, construir_ethernet,
    construir_icmp, construir_ipv4, construir_udp, dhcp, leer_arp, leer_dhcp, leer_ethernet, leer_icmp, leer_ipv4, leer_udp,
    operacion_arp, protocolo_ip, tipo_ethernet, tipo_icmp,
};
use red::trama::Ip4;
use red::{Cliente, ConfigFija, ErrorRed, InterfazExterna, OpcionesPing, Suscripcion};

use crate::apoyo::{en_segundo_plano, plazo_ms};
use crate::ctx::Ctx;
use crate::informe::{Falla, Informe, R, dice, exigir};
use crate::pruebas::administrador::Prueba as PruebaAdministrador;
use crate::pruebas::manejadores::{Manejadores, Unir};

/// Fabricante y modelo de la Ethernet de la máquina de César.
const REALTEK: (u16, u16) = (0x10ec, 0x8168);

/// La MAC de la interfaz externa simulada (administrada localmente).
const MAC_PROPIA: Mac = [0x02, 0x4e, 0x56, 0x00, 0x00, 0x01];
/// La MAC de la puerta de enlace y servidor simulados.
const MAC_PAR: Mac = [0x02, 0x4e, 0x56, 0x00, 0x00, 0xfe];
const IP_PAR: Ip4 = [10, 77, 0, 1];
const IP_DNS2: Ip4 = [10, 77, 0, 2];
const IP_OFRECIDA: Ip4 = [10, 77, 0, 50];
const MASCARA: Ip4 = [255, 255, 255, 0];
/// Métrica de las interfaces simuladas: antes que cualquier red de verdad.
const METRICA_SIMULADA: u32 = 1;
const NOMBRE_EXTERNA: &str = "prueba";
/// La lista de búsqueda que el servidor DHCP simulado entrega (opción 119).
const DOMINIOS_DHCP: [&str; 2] = ["red.nuvarok.prueba", "lab.nuvarok.prueba"];
/// Puerto UDP propio de las pruebas de sockets.
const PUERTO_PRUEBA: u16 = 40000;
/// Puerto UDP del par simulado.
const PUERTO_PAR: u16 = 7;

/// Lo que queda vivo de esta sección: el servicio corriendo y su conexión.
pub struct Prueba {
    /// El proceso donde corre el servicio (el suyo o el de su anfitrión).
    proceso: u64,
    cliente: Cliente,
    par: Option<Par>,
}

impl Prueba {
    /// La conexión de esta sección con el servicio (la usan las pruebas del
    /// celular por RNDIS).
    pub fn cliente(&self) -> &Cliente {
        &self.cliente
    }

    /// Otra conexión con el servicio, para dársela a otro programa.
    pub fn conectar_canal(&self) -> Result<Canal, Falla> {
        r(self.cliente.conectar_canal(), "red: CONECTAR")
    }

    /// Con qué se le dan las conexiones que otros manejadores ya tienen.
    pub fn unir(&self) -> Result<Unir, Falla> {
        let c = Cliente::nuevo(self.conectar_canal()?);
        Ok(alloc::boxed::Box::new(move |suyo: &Canal| r(c.atender_canal(suyo), "red: CONECTAR")))
    }
}

/// La interfaz externa y el nombre con el que quedó registrada.
struct Par {
    ext: InterfazExterna,
    id: u32,
}

/// Les da `red` a los manejadores que son sus clientes y corren en un anfitrión que
/// arrancó antes que ella; si no corre, les dice que no la habrá.
pub fn para_los_demas(red: Option<&Prueba>, manejadores: &mut Manejadores) -> Result<(), Falla> {
    match red.map(Prueba::unir).transpose() {
        Ok(unir) => manejadores.ya_corre(NOMBRE_CANAL, unir),
        Err(f) => manejadores.ya_corre(NOMBRE_CANAL, None).and(Err(f)),
    }
}

/// Lanza el servicio sin probarlo.
pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&PruebaAdministrador>,
    manejadores: &mut Manejadores,
) -> Result<Prueba, Falla> {
    let mut lanzamiento = None;
    lanzar_servicio(ctx, programas, administrador, manejadores, &mut lanzamiento)?;
    let (proceso, cliente) = lanzamiento.ok_or_else(|| Falla::texto("no quedó lanzado"))?;
    Ok(Prueba { proceso, cliente, par: None })
}

pub fn ejecutar(
    informe: &mut Informe,
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&PruebaAdministrador>,
    manejadores: &mut Manejadores,
) -> Option<Prueba> {
    informe.seccion("red en modo usuario (servicio red)");
    let mut lanzamiento: Option<(u64, Cliente)> = None;
    informe.probar("Lanzar red (ProcesoCrear, ProcesoCargar, ProcesoDarManija, ProcesoIniciar)", || {
        lanzar_servicio(ctx, programas, administrador, manejadores, &mut lanzamiento)
    });
    let (proceso, cliente) = lanzamiento?;
    let mut p = Prueba { proceso, cliente, par: None };

    informe.probar_con("Interfaces de red (INTERFACES)", |detalle| interfaces(&p, administrador, detalle));
    informe.probar_con("Energía: el servicio está suscrito a los eventos de energía", |detalle| energia(&p, detalle));
    informe.probar_con("Interfaz externa: registro, rechazos y sin enlace", |detalle| externa_registro(&mut p, detalle));
    informe.probar_con("DHCP simulado (DISCOVER, OFFER, REQUEST, ACK) y ARP gratuito", |detalle| dhcp_simulado(&p, detalle));
    informe.probar_con("Rutas y servidores DNS que dio el DHCP", |detalle| rutas_y_dns(&p, detalle));
    informe.probar_con("ARP y ping a la puerta de enlace (eco con respuesta, sin respuesta, sin ARP)", |detalle| {
        ping_puerta(&p, detalle)
    });
    informe.probar("Eco recibido: la pila lo contesta", || eco_recibido(&p));
    informe.probar_con("Sockets UDP: enviar, recibir, suma de comprobación y rechazos", |detalle| sockets(&p, detalle));
    informe.probar_con("Bucle local (lo): UDP, datagramas fragmentados y ping", |detalle| tcp::bucle_udp(&p, detalle));
    informe.probar_con("TCP por el bucle: 6 MiB y 2 MiB con el contenido comprobado, cierre ordenado", |detalle| tcp::tcp_bucle(&p, detalle));
    informe.probar_con("TCP por el bucle: rechazo, plazo, cierre a medias, RST, opciones y varias conexiones", |detalle| {
        tcp::tcp_bucle_cierres(&p, detalle)
    });
    informe.probar_con("TCP contra el par simulado: opciones, RTO, MTU por ICMP, RST (RFC 5961), reintento del SYN y cierre", |detalle| {
        tcp::tcp_par_activa(&p, detalle)
    });
    informe.probar_con("TCP: SYN flood con cookies, ACK falso y conexiones aceptadas", |detalle| tcp::tcp_par_pasiva(&p, detalle));
    informe.probar_con("TCP: sonda de cola (TLP, RFC 8985): la cola perdida se repara antes del RTO", |detalle| tcp_extras::tlp(&p, detalle));
    informe.probar_con("TCP: RACK (RFC 8985): reordenamiento sin retransmitir, pérdida con SACK encima y retransmisión perdida", |detalle| {
        tcp_extras::rack(&p, detalle)
    });
    informe.probar_con("TCP: ECN (RFC 3168): ECE|CWR en el SYN, una reducción por ventana con ECE y CWR", |detalle| tcp_extras::ecn(&p, detalle));
    informe.probar_con("TCP: ECN en la cabecera IP: ECT(0) solo en datos nuevos y CE → ECE hasta CWR", |detalle| tcp_extras::ecn_ip(&p, detalle));
    informe.probar_con("TCP: MTU sin ICMP (PLPMTUD, RFC 4821 y 8899): agujero negro y búsqueda con sondas", |detalle| {
        tcp_extras::mtu_sin_icmp(&p, detalle)
    });
    informe.probar_con("IPv4: fragmentar al enviar y reensamblar al recibir (desorden, duplicado, solapamiento)", |detalle| {
        tcp::fragmentos(&p, detalle)
    });
    ipv6::ejecutar(informe, &p);
    informe.probar_con("Dirección fija, ping local y vuelta a DHCP", |detalle| direccion_fija(&p, detalle));
    informe.probar_con("Enlace que cae y vuelve (avisos, dirección, rutas)", |detalle| enlace_hotplug(&p, detalle));
    informe.probar("Retiro de la interfaz externa al cerrar su canal", || retiro(&mut p));
    Some(p)
}

/// Las pruebas por la Ethernet de la máquina. Van cuando ya hay discos y USB: su
/// controlador es un módulo que puede venir de la memoria USB.
pub fn con_la_ethernet(informe: &mut Informe, p: &Prueba) {
    informe.seccion("red por la Ethernet de la máquina");
    informe.probar_con("Ethernet integrada: chip, MAC, interrupción y enlace", |detalle| integrada(p, detalle));
    informe.probar_con("Red real: DNS por UDP y TCP al puerto 53 del servidor que dio el DHCP", |detalle| tcp::red_real(p, detalle));
    informe.probar_con("IPv6: red real (SLAAC y ping a la puerta de enlace IPv6 de la Ethernet integrada)", |detalle| ipv6::red_real6(p, detalle));
}

// --- Utilidades ----------------------------------------------------------------------------------

/// Si la trama Ethernet lleva IPv6 (tráfico de fondo que las pruebas de IPv4 no cuentan).
fn es_ipv6(t: &[u8]) -> bool {
    leer_ethernet(t).is_ok_and(|e| e.tipo == tipo_ethernet::IPV6)
}

fn falla(que: &str, e: ErrorRed) -> Falla {
    match e {
        ErrorRed::Sistema(s) => Falla::con_error(que, s),
        otro => Falla::texto(format!("{}: {}", que, otro)),
    }
}

fn r<T>(resultado: Result<T, ErrorRed>, que: &str) -> Result<T, Falla> {
    resultado.map_err(|e| falla(que, e))
}

fn exigir_error<T>(resultado: Result<T, ErrorRed>, esperado: ErrorRed, que: &str) -> Result<(), Falla> {
    match resultado {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::texto(format!("{}: se esperaba {} y dio {}", que, esperado, e))),
        Ok(_) => Err(Falla::texto(format!("{}: se esperaba {} y salió bien", que, esperado))),
    }
}

fn duplex(d: u8) -> &'static str {
    match d {
        1 => "half",
        2 => "full",
        _ => "?",
    }
}

pub fn describir(i: &InfoInterfaz) -> String {
    let enlace = if i.enlace != 0 {
        format!("con enlace {} Mbit/s {}", i.velocidad, duplex(i.duplex))
    } else {
        String::from("sin enlace")
    };
    let direccion = if i.direccion == [0; 4] {
        String::from("sin dirección")
    } else {
        format!(
            "{}/{} puerta {} ({})",
            texto_ip(&i.direccion),
            texto_ip(&i.mascara),
            texto_ip(&i.puerta),
            if i.configuracion == configuracion::FIJA { "fija" } else { "DHCP" }
        )
    };
    format!(
        "{} (id {}) {} MAC {} MTU {} · {} · {} · DHCP estado {} · tramas rx {} tx {}",
        i.nombre(),
        i.id,
        match i.tipo {
            tipo_interfaz::INTEGRADA => "integrada",
            tipo_interfaz::BUCLE => "bucle local",
            _ => "externa",
        },
        texto_mac(&i.mac),
        i.mtu,
        enlace,
        direccion,
        i.estado_dhcp,
        i.tramas_rx,
        i.tramas_tx
    )
}

/// Espera hasta `ms` a que la interfaz cumpla la condición; devuelve cómo
/// quedó o, si no se cumple, una falla que dice cómo estaba.
fn esperar_info(
    cliente: &Cliente,
    nombre: &str,
    ms: u64,
    que: &str,
    mut cumple: impl FnMut(&InfoInterfaz) -> bool,
) -> Result<InfoInterfaz, Falla> {
    let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
    loop {
        let info = r(cliente.interfaz(nombre), "red: INTERFACES")?
            .ok_or_else(|| Falla::texto(format!("la interfaz «{}» no está en la lista", nombre)))?;
        if cumple(&info) {
            return Ok(info);
        }
        if limite.vencido() {
            return Err(Falla::texto(format!("en {} ms no se logró {}; la interfaz está así: {}", ms, que, describir(&info))));
        }
        hilo::dormir(Duracion::desde_ms(20));
    }
}

fn prueba_par(p: &Prueba) -> Result<&Par, Falla> {
    p.par.as_ref().ok_or_else(|| Falla::texto("no hay interfaz externa registrada: falló la prueba de registro"))
}

fn nombre_de(p: &Prueba) -> Result<String, Falla> {
    let par = prueba_par(p)?;
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    lista
        .iter()
        .find(|i| i.id == par.id)
        .map(|i| String::from(i.nombre()))
        .ok_or_else(|| Falla::texto("la interfaz externa ya no está en la lista"))
}

// --- El otro lado de la red -----------------------------------------------------------------------

fn trama_ip(origen: Mac, destino: Mac, ip_origen: Ip4, ip_destino: Ip4, protocolo: u8, carga: &[u8]) -> Vec<u8> {
    let paquete = construir_ipv4(&ip_origen, &ip_destino, protocolo, 64, 0x1234, carga);
    construir_ethernet(&destino, &origen, tipo_ethernet::IPV4, &paquete)
}

fn trama_udp(
    origen: Mac,
    destino: Mac,
    ip_origen: Ip4,
    ip_destino: Ip4,
    puerto_origen: u16,
    puerto_destino: u16,
    carga: &[u8],
) -> Vec<u8> {
    let udp = construir_udp(&ip_origen, &ip_destino, puerto_origen, puerto_destino, carga);
    trama_ip(origen, destino, ip_origen, ip_destino, protocolo_ip::UDP, &udp)
}

fn trama_dhcp(tipo: u8, xid: u32) -> Vec<u8> {
    let m = MensajeDhcp {
        op: dhcp::RESPUESTA,
        xid,
        chaddr: MAC_PROPIA,
        yiaddr: IP_OFRECIDA,
        siaddr: IP_PAR,
        tipo,
        mascara: Some(MASCARA),
        routers: vec![IP_PAR],
        dns: vec![IP_PAR, IP_DNS2],
        arrendamiento: Some(3600),
        servidor: Some(IP_PAR),
        dominios: vec![String::from(DOMINIOS_DHCP[0]), String::from(DOMINIOS_DHCP[1])],
        ..MensajeDhcp::default()
    };
    trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_DIFUSION, dhcp::PUERTO_SERVIDOR, dhcp::PUERTO_CLIENTE, &construir_dhcp(&m))
}

fn trama_arp(destino: Mac, a: &Arp) -> Vec<u8> {
    construir_ethernet(&destino, &a.mac_origen, tipo_ethernet::ARP, &construir_arp(a))
}

struct DhcpVisto {
    eth_destino: Mac,
    ip_origen: Ip4,
    ip_destino: Ip4,
    msg: MensajeDhcp,
}

fn dhcp_visto(t: &[u8]) -> Option<DhcpVisto> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 {
        return None;
    }
    let ip = leer_ipv4(e.carga).ok()?;
    if ip.protocolo != protocolo_ip::UDP {
        return None;
    }
    let u = leer_udp(&ip.origen, &ip.destino, ip.carga).ok()?;
    if u.puerto_destino != dhcp::PUERTO_SERVIDOR {
        return None;
    }
    let msg = leer_dhcp(u.carga).ok()?;
    Some(DhcpVisto { eth_destino: e.destino, ip_origen: ip.origen, ip_destino: ip.destino, msg })
}

struct UdpVisto {
    eth_destino: Mac,
    ip_origen: Ip4,
    ip_destino: Ip4,
    puerto_origen: u16,
    puerto_destino: u16,
    datos: Vec<u8>,
}

fn udp_visto(t: &[u8]) -> Option<UdpVisto> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 {
        return None;
    }
    let ip = leer_ipv4(e.carga).ok()?;
    if ip.protocolo != protocolo_ip::UDP {
        return None;
    }
    let u = leer_udp(&ip.origen, &ip.destino, ip.carga).ok()?;
    Some(UdpVisto {
        eth_destino: e.destino,
        ip_origen: ip.origen,
        ip_destino: ip.destino,
        puerto_origen: u.puerto_origen,
        puerto_destino: u.puerto_destino,
        datos: u.carga.to_vec(),
    })
}

fn arp_visto(t: &[u8]) -> Option<(Mac, Arp)> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::ARP {
        return None;
    }
    Some((e.destino, leer_arp(e.carga).ok()?))
}

struct EcoVisto {
    eth_destino: Mac,
    ip_origen: Ip4,
    ip_destino: Ip4,
    ttl: u8,
    tipo: u8,
    resto: [u8; 4],
    carga: Vec<u8>,
}

fn icmp_visto(t: &[u8]) -> Option<EcoVisto> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 {
        return None;
    }
    let ip = leer_ipv4(e.carga).ok()?;
    if ip.protocolo != protocolo_ip::ICMP {
        return None;
    }
    let m = leer_icmp(ip.carga).ok()?;
    Some(EcoVisto {
        eth_destino: e.destino,
        ip_origen: ip.origen,
        ip_destino: ip.destino,
        ttl: ip.ttl,
        tipo: m.tipo,
        resto: m.resto,
        carga: m.carga.to_vec(),
    })
}

impl Par {
    /// Espera una trama que cumpla `f` (las demás se descartan).
    fn esperar<T>(&self, ms: u64, que: &str, mut f: impl FnMut(&[u8]) -> Option<T>) -> Result<T, Falla> {
        let limite = plazo_ms(ms);
        let mut vistas = 0u32;
        loop {
            match self.ext.esperar_trama(limite) {
                Ok(t) => {
                    vistas += 1;
                    if let Some(v) = f(&t) {
                        return Ok(v);
                    }
                }
                Err(ErrorRed::Sistema(Error::PlazoVencido)) => {
                    return Err(Falla::texto(format!(
                        "en {} ms no salió del servicio {} (se vieron {} tramas que no eran)",
                        ms, que, vistas
                    )));
                }
                Err(e) => return Err(falla(que, e)),
            }
        }
    }

    fn enviar(&self, trama: &[u8]) -> Result<(), Falla> {
        r(self.ext.entregar_trama(trama), "red: entregar la trama al servicio")
    }

    /// Cuántas tramas están esperando ahora, y cuántas son solicitudes ARP
    /// para `ip`.
    fn contar_arp(&self, ip: Ip4) -> (u32, u32) {
        let (mut todas, mut arp) = (0, 0);
        while let Ok(t) = self.ext.leer_trama() {
            // El tráfico de IPv6 de fondo (MLD, solicitudes de router, vecinos) no cuenta en estas pruebas de IPv4.
            if es_ipv6(&t) {
                continue;
            }
            todas += 1;
            if arp_visto(&t).is_some_and(|(_, a)| a.operacion == operacion_arp::SOLICITUD && a.ip_destino == ip) {
                arp += 1;
            }
        }
        (todas, arp)
    }

    /// Tira lo que haya esperando.
    fn vaciar(&self) -> u32 {
        let mut n = 0;
        while let Ok(t) = self.ext.leer_trama() {
            if !es_ipv6(&t) {
                n += 1;
            }
        }
        n
    }

    /// El servidor simulado atiende una petición de dirección completa: espera
    /// el DISCOVER, ofrece, espera el REQUEST y confirma. Devuelve lo que vio
    /// del DISCOVER.
    fn dar_direccion(&self) -> Result<DhcpVisto, Falla> {
        let d = self.esperar(5000, "el DISCOVER", |t| {
            dhcp_visto(t).filter(|v| v.msg.tipo == dhcp::tipo::DISCOVER && v.msg.chaddr == MAC_PROPIA)
        })?;
        self.enviar(&trama_dhcp(dhcp::tipo::OFFER, d.msg.xid))?;
        let q = self.esperar(5000, "el REQUEST", |t| {
            dhcp_visto(t).filter(|v| v.msg.tipo == dhcp::tipo::REQUEST && v.msg.xid == d.msg.xid)
        })?;
        exigir(q.msg.ip_pedida == Some(IP_OFRECIDA), || {
            format!("el REQUEST pide {:?} y se ofreció {}", q.msg.ip_pedida.map(|i| texto_ip(&i)), texto_ip(&IP_OFRECIDA))
        })?;
        exigir(q.msg.servidor == Some(IP_PAR), || "el REQUEST no nombra al servidor que ofreció".into())?;
        self.enviar(&trama_dhcp(dhcp::tipo::ACK, d.msg.xid))?;
        Ok(d)
    }

    /// Espera el ARP gratuito de la dirección dada.
    fn esperar_arp_gratuito(&self, ip: Ip4) -> Result<(), Falla> {
        self.esperar(3000, "el ARP gratuito de la dirección nueva", |t| {
            arp_visto(t).filter(|(d, a)| *d == MAC_DIFUSION && a.ip_origen == ip && a.ip_destino == ip && a.mac_origen == MAC_PROPIA)
        })?;
        Ok(())
    }
}

// --- Lanzar ---------------------------------------------------------------------------------------

fn lanzar_servicio(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    administrador: Option<&PruebaAdministrador>,
    manejadores: &mut Manejadores,
    salida: &mut Option<(u64, Cliente)>,
) -> R {
    let entregado = manejadores.tomar(ctx, programas, administrador, NOMBRE_CANAL)?;
    *salida = Some((entregado.proceso, Cliente::nuevo(entregado.canal)));
    Ok(dice(entregado.que, entregado.medido))
}

// --- Interfaces y Ethernet integrada --------------------------------------------------------------

fn interfaces(p: &Prueba, administrador: Option<&PruebaAdministrador>, detalle: &mut Vec<String>) -> R {
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    for i in &lista {
        detalle.push(describir(i));
    }
    let integradas = lista.iter().filter(|i| i.tipo == tipo_interfaz::INTEGRADA).count();
    let hay_realtek = administrador.is_some_and(|a| a.tiene_aparato(REALTEK.0, REALTEK.1));
    exigir(!hay_realtek || integradas >= 1, || {
        format!("el administrador lista la Ethernet {:04x}:{:04x} y el servicio no creó su interfaz", REALTEK.0, REALTEK.1)
    })?;
    for (k, i) in lista.iter().enumerate() {
        exigir(!i.nombre().is_empty(), || format!("la interfaz {} no tiene nombre", i.id))?;
        exigir(!lista[..k].iter().any(|o| o.nombre() == i.nombre() || o.id == i.id), || {
            format!("el nombre o el id de «{}» se repite", i.nombre())
        })?;
    }
    Ok(dice(
        "pidió la lista de interfaces al servicio",
        format!("{} interfaces ({} integradas); el administrador {} la Ethernet Realtek", lista.len(), integradas, if hay_realtek { "lista" } else { "no lista" }),
    ))
}

/// El servicio oye los eventos de energía (`SUSPENDIENDO` y `REANUDADO`): solo
/// lee su informe; no duerme la máquina ni manda ninguna trama.
fn energia(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let e = r(p.cliente.energia(), "red: ENERGIA")?;
    detalle.push(format!(
        "suscrito {}, suspensiones {}, reanudaciones {}, veces que volvió a tomar la Ethernet {}, fallos al reanudar {}",
        e.suscrito, e.suspensiones, e.reanudaciones, e.retomados, e.fallidos
    ));
    exigir(e.suscrito == 1, || {
        String::from("el servicio de red no está suscrito a los eventos de energía: no sabrá cuándo reanudar tras dormir o hibernar (¿se le dio el recurso de energía en su mensaje inicial?)")
    })?;
    Ok(dice(
        "pidió el informe de energía del servicio (ENERGIA)",
        format!("suscrito; {} reanudaciones recibidas hasta ahora", e.reanudaciones),
    ))
}

fn integrada(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    let Some(i) = lista.iter().find(|i| i.tipo == tipo_interfaz::INTEGRADA) else {
        return Ok(dice("no hay Ethernet integrada que probar", "ninguna interfaz integrada en esta máquina"));
    };
    // Con el USB recién encendido el catálogo tarda en encontrar el módulo.
    let limite = Instante::ahora().mas(Duracion::desde_s(40));
    let mut texto = r(p.cliente.detalle(i.id), "red: DETALLE")?;
    while !texto.contains("manejador arrancado") && !texto.contains("no arrancó") && !limite.vencido() {
        hilo::dormir(Duracion::desde_ms(200));
        texto = r(p.cliente.detalle(i.id), "red: DETALLE")?;
    }
    let i = r(p.cliente.interfaz(i.nombre()), "red: INTERFACES")?.ok_or_else(|| Falla::texto("la interfaz desapareció"))?;
    for l in texto.lines() {
        detalle.push(String::from(l));
    }
    exigir(texto.contains("manejador arrancado"), || {
        format!("el manejador de {} no arrancó; el diario completo del arranque:\n{}", i.nombre(), texto)
    })?;
    exigir(i.mac != [0; 6], || format!("{} arrancó sin MAC", i.nombre()))?;
    let linea = |prefijo: &str| texto.lines().find(|l| l.starts_with(prefijo)).map(String::from).unwrap_or_default();
    let chip = linea("controlador");
    // Un cable recién puesto tarda unos segundos en negociar: se le da un plazo corto.
    let nombre = String::from(i.nombre());
    let info = match esperar_info(&p.cliente, &nombre, 3000, "enlace", |x| x.enlace != 0) {
        Ok(info) => info,
        Err(_) => {
            let info = r(p.cliente.interfaz(&nombre), "red: INTERFACES")?.ok_or_else(|| Falla::texto("la interfaz desapareció"))?;
            return Ok(dice(
                format!("el manejador arrancó y la interfaz {} tiene MAC {}", nombre, texto_mac(&info.mac)),
                format!("sin enlace (sin cable): espera a que aparezca; {}", chip),
            ));
        }
    };
    // Con enlace: dirección por DHCP y ping a la puerta de enlace.
    let con_direccion = esperar_info(&p.cliente, &nombre, 20_000, "una dirección por DHCP", |x| x.direccion != [0; 4])?;
    detalle.push(describir(&con_direccion));
    if con_direccion.puerta == [0; 4] {
        return Ok(dice(
            format!("enlace {} Mbit/s {}; dirección por DHCP {}", info.velocidad, duplex(info.duplex), texto_ip(&con_direccion.direccion)),
            "el servidor DHCP no dio puerta de enlace: no hay a quién hacer ping",
        ));
    }
    let eco = r(p.cliente.ping(con_direccion.puerta, &OpcionesPing::default()), "red: PING a la puerta de enlace")?;
    Ok(dice(
        format!(
            "enlace {} Mbit/s {}; dirección {} por DHCP; ping a la puerta {}",
            info.velocidad,
            duplex(info.duplex),
            texto_ip(&con_direccion.direccion),
            texto_ip(&con_direccion.puerta)
        ),
        format!("respuesta de {} bytes en {} (TTL {})", eco.bytes, eco.ida_y_vuelta, eco.ttl),
    ))
}

// --- Interfaz externa -----------------------------------------------------------------------------

fn externa_registro(p: &mut Prueba, detalle: &mut Vec<String>) -> R {
    let ext = r(p.cliente.registrar_externa(NOMBRE_EXTERNA, MAC_PROPIA, 1500), "red: REGISTRAR")?;
    let id = ext.id();
    p.par = Some(Par { ext, id });
    // Con un teléfono conectado hay dos rutas por defecto iguales y lo de estas
    // pruebas saldría a la red real: la simulada va primero (E-202).
    r(p.cliente.metrica(id, METRICA_SIMULADA), "red: METRICA")?;
    let info = r(p.cliente.interfaz(NOMBRE_EXTERNA), "red: INTERFACES")?
        .ok_or_else(|| Falla::texto("la interfaz registrada no aparece en la lista"))?;
    detalle.push(describir(&info));
    exigir(info.id == id && info.tipo == tipo_interfaz::EXTERNA, || "la interfaz registrada no es externa o su id no coincide".into())?;
    exigir(info.mac == MAC_PROPIA && info.mtu == 1500, || "la MAC o el MTU no son los registrados".into())?;
    exigir(info.enlace == 0 && info.direccion == [0; 4], || "una interfaz recién registrada debe estar sin enlace y sin dirección".into())?;
    exigir(info.estado_dhcp == estado_dhcp::SIN_ENLACE || info.estado_dhcp == estado_dhcp::NINGUNO, || {
        format!("el estado DHCP sin enlace es {}", info.estado_dhcp)
    })?;
    // Rechazos del registro.
    exigir_error(
        p.cliente.registrar_externa("otra", MAC_PROPIA, 1500),
        ErrorRed::Sistema(Error::YaExiste),
        "registrar dos interfaces con la misma MAC",
    )?;
    exigir_error(
        p.cliente.registrar_externa("otra", [0x01, 0x00, 0x5e, 0x00, 0x00, 0x01], 1500),
        ErrorRed::Sistema(Error::ArgumentoInvalido),
        "registrar una MAC de grupo",
    )?;
    exigir_error(
        p.cliente.registrar_externa("otra", [0x02, 0x4e, 0x56, 0x00, 0x00, 0x02], 100),
        ErrorRed::Sistema(Error::ArgumentoInvalido),
        "registrar con MTU de 100",
    )?;
    // Sin enlace: nada sale.
    let socket = r(p.cliente.abrir_udp(PUERTO_PRUEBA + 1, info.id), "red: ABRIR_UDP en la interfaz externa")?;
    exigir_error(
        p.cliente.enviar_udp(&socket, IP_PAR, PUERTO_PAR, b"sin enlace"),
        ErrorRed::SinEnlace,
        "enviar por una interfaz sin enlace",
    )?;
    r(p.cliente.cerrar_udp(socket), "red: CERRAR_UDP")?;
    // Peticiones a lo que no existe.
    exigir_error(p.cliente.abrir_udp(1, 9999), ErrorRed::InterfazInexistente, "abrir un socket en una interfaz que no existe")?;
    exigir_error(p.cliente.detalle(9999), ErrorRed::InterfazInexistente, "detalle de una interfaz que no existe")?;
    exigir_error(p.cliente.dhcp(9999), ErrorRed::InterfazInexistente, "DHCP en una interfaz que no existe")?;
    exigir_error(
        p.cliente.fijar(
            info.id,
            &ConfigFija { direccion: [127, 0, 0, 1], mascara: [255, 0, 0, 0], ..ConfigFija::default() },
        ),
        ErrorRed::Sistema(Error::ArgumentoInvalido),
        "fijar la dirección 127.0.0.1",
    )?;
    exigir_error(
        p.cliente.fijar(
            info.id,
            &ConfigFija { direccion: [192, 168, 9, 9], mascara: [255, 0, 255, 0], ..ConfigFija::default() },
        ),
        ErrorRed::Sistema(Error::ArgumentoInvalido),
        "fijar una máscara que no es contigua",
    )?;
    Ok(dice(
        "registró una interfaz externa (canal de tramas) y le pidió lo que no se puede",
        format!("id {}, MAC {}, sin enlace; 3 registros y 5 peticiones rechazados con su error", id, texto_mac(&MAC_PROPIA)),
    ))
}

fn dhcp_simulado(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    let nombre = nombre_de(p)?;
    par.vaciar();
    r(par.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    let d = par.dar_direccion()?;
    exigir(d.eth_destino == MAC_DIFUSION, || "el DISCOVER no salió a la difusión de Ethernet".into())?;
    exigir(d.ip_origen == [0; 4] && d.ip_destino == IP_DIFUSION, || {
        format!("el DISCOVER va de {} a {}", texto_ip(&d.ip_origen), texto_ip(&d.ip_destino))
    })?;
    exigir(d.msg.difusion && d.msg.op == dhcp::PETICION, || "el DISCOVER no pide respuesta por difusión".into())?;
    detalle.push(format!("DISCOVER visto: transacción {:#010x}", d.msg.xid));
    let info = esperar_info(&p.cliente, &nombre, 3000, "la dirección del ACK", |x| x.direccion == IP_OFRECIDA)?;
    detalle.push(describir(&info));
    exigir(info.enlace == 1 && info.velocidad == 1000 && info.duplex == 2, || "el enlace informado no es 1000 Mbit/s full".into())?;
    exigir(info.mascara == MASCARA && info.puerta == IP_PAR, || "la máscara o la puerta no son las del ACK".into())?;
    exigir(info.dns[0] == IP_PAR && info.dns[1] == IP_DNS2, || "los DNS de la interfaz no son los del ACK".into())?;
    exigir(info.servidor_dhcp == IP_PAR, || "el servidor DHCP no es el que confirmó".into())?;
    exigir(info.configuracion == configuracion::DHCP && info.estado_dhcp == estado_dhcp::ASIGNADA, || {
        format!("configuración {} y estado DHCP {}", info.configuracion, info.estado_dhcp)
    })?;
    exigir((3500..=3600).contains(&info.arrendamiento_s), || format!("el arrendamiento es de {} s", info.arrendamiento_s))?;
    par.esperar_arp_gratuito(IP_OFRECIDA)?;
    Ok(dice(
        "informó enlace 1000 Mbit/s full, hizo de servidor DHCP y esperó el ARP gratuito",
        format!(
            "dirección {} máscara {} puerta {} por {} s; ARP gratuito visto",
            texto_ip(&info.direccion),
            texto_ip(&info.mascara),
            texto_ip(&info.puerta),
            info.arrendamiento_s
        ),
    ))
}

fn rutas_y_dns(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    let rutas = r(p.cliente.rutas(), "red: RUTAS")?;
    for e in &rutas {
        detalle.push(format!(
            "ruta {}/{} por {} interfaz {} métrica {}",
            texto_ip(&e.destino),
            texto_ip(&e.mascara),
            if e.puerta == [0; 4] { String::from("conectada") } else { texto_ip(&e.puerta) },
            e.interfaz,
            e.metrica
        ));
    }
    let conectada = rutas.iter().position(|e| e.interfaz == par.id && e.destino == [10, 77, 0, 0] && e.mascara == MASCARA && e.puerta == [0; 4]);
    let por_defecto = rutas.iter().position(|e| e.interfaz == par.id && e.destino == [0; 4] && e.mascara == [0; 4] && e.puerta == IP_PAR);
    exigir(conectada.is_some(), || "falta la ruta conectada 10.77.0.0/24 de la interfaz externa".into())?;
    exigir(por_defecto.is_some(), || "falta la ruta por defecto por 10.77.0.1 de la interfaz externa".into())?;
    // Se elige la de máscara más larga: en la tabla, la conectada va antes.
    exigir(conectada < por_defecto, || "la ruta conectada debe preceder a la de por defecto".into())?;
    let dns = r(p.cliente.dns(), "red: DNS")?;
    for d in &dns {
        detalle.push(format!("DNS {} (de la interfaz {})", texto_ip(&d.direccion), d.interfaz));
    }
    exigir(dns.iter().any(|d| d.direccion == IP_PAR && d.interfaz == par.id), || "falta el DNS 10.77.0.1".into())?;
    exigir(dns.iter().any(|d| d.direccion == IP_DNS2 && d.interfaz == par.id), || "falta el DNS 10.77.0.2".into())?;
    // La lista de búsqueda de dominios (opción 119 del ACK) sale en DOMINIOS, en el orden del servidor.
    let dominios: Vec<String> = r(p.cliente.dominios(), "red: DOMINIOS")?
        .iter()
        .filter(|d| d.interfaz == par.id && d.origen == red::origen_dominio::DHCP4)
        .map(|d| d.nombre_texto())
        .collect();
    exigir(dominios == DOMINIOS_DHCP.to_vec(), || format!("los dominios del DHCP son {:?} y debían ser {:?}", dominios, DOMINIOS_DHCP))?;
    detalle.push(format!("dominios de búsqueda del DHCP: {}", dominios.join(", ")));
    Ok(dice(
        "pidió la tabla de rutas y los servidores DNS",
        format!("{} rutas (conectada y por defecto de la externa) y {} servidores DNS", rutas.len(), dns.len()),
    ))
}

/// Un ping en otro hilo (con su propia conexión) mientras esta prueba hace de
/// la máquina de enfrente.
fn ping_en_hilo(
    p: &Prueba,
    destino: Ip4,
    opciones: OpcionesPing,
) -> Result<crate::apoyo::EnSegundoPlano<Result<red::cliente::RespuestaPing, ErrorRed>>, Falla> {
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    en_segundo_plano("ping", move || Cliente::nuevo(canal).ping(destino, &opciones))
}

fn responder_eco(par: &Par, e: &EcoVisto) -> Result<(), Falla> {
    let icmp = construir_icmp(tipo_icmp::RESPUESTA_ECO, 0, e.resto, &e.carga);
    par.enviar(&trama_ip(MAC_PAR, MAC_PROPIA, e.ip_destino, e.ip_origen, protocolo_ip::ICMP, &icmp))
}

fn ping_puerta(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    par.vaciar();
    // 1. Primer ping: hay que resolver la puerta por ARP.
    let hilo = ping_en_hilo(p, IP_PAR, OpcionesPing::default())?;
    let (destino, a) = par.esperar(3000, "la solicitud ARP de la puerta de enlace", |t| {
        arp_visto(t).filter(|(_, a)| a.operacion == operacion_arp::SOLICITUD && a.ip_destino == IP_PAR && a.ip_origen != IP_PAR)
    })?;
    exigir(destino == MAC_DIFUSION && a.ip_origen == IP_OFRECIDA && a.mac_origen == MAC_PROPIA, || {
        "la solicitud ARP no sale de la dirección y la MAC propias a la difusión".into()
    })?;
    par.enviar(&trama_arp(
        MAC_PROPIA,
        &Arp { operacion: operacion_arp::RESPUESTA, mac_origen: MAC_PAR, ip_origen: IP_PAR, mac_destino: MAC_PROPIA, ip_destino: IP_OFRECIDA },
    ))?;
    let eco = par.esperar(3000, "la solicitud de eco", |t| icmp_visto(t).filter(|e| e.tipo == tipo_icmp::SOLICITUD_ECO && e.ip_destino == IP_PAR))?;
    exigir(eco.eth_destino == MAC_PAR, || "el eco no va a la MAC que contestó ARP".into())?;
    exigir(eco.ip_origen == IP_OFRECIDA && eco.ttl == 64, || "el eco no sale de la dirección propia con TTL 64".into())?;
    exigir(eco.resto == [0x4e, 0x56, 0x00, 0x01], || "el identificador y la secuencia del eco no son los pedidos".into())?;
    exigir(eco.carga.len() == 32 && eco.carga.iter().enumerate().all(|(k, b)| *b == k as u8), || "la carga del eco no es la pedida".into())?;
    responder_eco(par, &eco)?;
    let respuesta = r(hilo.esperar(3000)?, "red: PING a la puerta")?;
    exigir(respuesta.bytes == 32 && respuesta.ttl == 64, || format!("la respuesta dice {} bytes y TTL {}", respuesta.bytes, respuesta.ttl))?;
    detalle.push(format!("primer ping: {} (con ARP)", respuesta.ida_y_vuelta));

    // 2. Segundo ping: la puerta ya está en la tabla ARP, no debe preguntarla.
    let opciones = OpcionesPing { identificador: 0x1111, secuencia: 7, largo: 100, ..OpcionesPing::default() };
    let hilo = ping_en_hilo(p, IP_PAR, opciones)?;
    let mut preguntas = 0u32;
    let eco = par.esperar(3000, "la segunda solicitud de eco", |t| {
        if arp_visto(t).is_some_and(|(_, a)| a.operacion == operacion_arp::SOLICITUD && a.ip_destino == IP_PAR) {
            preguntas += 1;
        }
        icmp_visto(t).filter(|e| e.tipo == tipo_icmp::SOLICITUD_ECO && e.ip_destino == IP_PAR)
    })?;
    exigir(preguntas == 0, || format!("el servicio volvió a preguntar ARP {} veces por una dirección que ya conocía", preguntas))?;
    exigir(eco.resto == [0x11, 0x11, 0x00, 0x07] && eco.carga.len() == 100, || "el segundo eco no trae lo pedido".into())?;
    responder_eco(par, &eco)?;
    let respuesta = r(hilo.esperar(3000)?, "red: PING (segundo)")?;
    exigir(respuesta.bytes == 100, || format!("la segunda respuesta dice {} bytes", respuesta.bytes))?;
    detalle.push(format!("segundo ping: {} (sin ARP, 100 bytes)", respuesta.ida_y_vuelta));

    // 3. Una respuesta que no es la esperada no cuenta: el ping vence.
    let corto = OpcionesPing { plazo: Duracion::desde_ms(600), identificador: 0x2222, secuencia: 1, ..OpcionesPing::default() };
    let hilo = ping_en_hilo(p, IP_PAR, corto)?;
    let eco = par.esperar(3000, "la tercera solicitud de eco", |t| icmp_visto(t).filter(|e| e.tipo == tipo_icmp::SOLICITUD_ECO && e.ip_destino == IP_PAR))?;
    let mut otro = eco;
    otro.resto = [0x99, 0x99, 0x00, 0x01];
    responder_eco(par, &otro)?;
    match hilo.esperar(3000)? {
        Err(ErrorRed::SinRespuesta) => detalle.push(String::from("tercer ping: una respuesta con otro identificador no cuenta; venció el plazo (SinRespuesta)")),
        otro => return Err(Falla::texto(format!("el ping con respuesta ajena debía vencer con SinRespuesta y dio {:?}", otro.map(|x| x.bytes)))),
    }

    // 4. Un vecino que no contesta ARP: tres solicitudes y ArpSinRespuesta.
    par.vaciar();
    let ausente: Ip4 = [10, 77, 0, 77];
    let opciones = OpcionesPing { plazo: Duracion::desde_s(6), ..OpcionesPing::default() };
    let inicio = Instante::ahora();
    exigir_error(p.cliente.ping(ausente, &opciones), ErrorRed::ArpSinRespuesta, "ping a un vecino que no contesta ARP")?;
    let tardo = inicio.transcurrido();
    let (_, solicitudes) = par.contar_arp(ausente);
    exigir(solicitudes == 3, || format!("el servicio hizo {} solicitudes ARP al vecino ausente y debían ser 3", solicitudes))?;
    detalle.push(format!("cuarto ping: {} solicitudes ARP sin respuesta y ArpSinRespuesta a los {}", solicitudes, tardo));
    Ok(dice(
        "hizo de puerta de enlace: contestó ARP y eco, ignoró una respuesta ajena y dejó sin ARP a un vecino",
        "4 pings con el resultado esperado",
    ))
}

fn eco_recibido(p: &Prueba) -> R {
    let par = prueba_par(p)?;
    par.vaciar();
    let carga: Vec<u8> = (0..40u8).map(|k| k.wrapping_mul(3)).collect();
    let icmp = construir_icmp(tipo_icmp::SOLICITUD_ECO, 0, [0xab, 0xcd, 0x00, 0x09], &carga);
    par.enviar(&trama_ip(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, protocolo_ip::ICMP, &icmp))?;
    let e = par.esperar(3000, "la respuesta al eco", |t| icmp_visto(t).filter(|e| e.tipo == tipo_icmp::RESPUESTA_ECO))?;
    exigir(e.eth_destino == MAC_PAR && e.ip_origen == IP_OFRECIDA && e.ip_destino == IP_PAR, || {
        "la respuesta al eco no va de la dirección propia a quien preguntó".into()
    })?;
    exigir(e.resto == [0xab, 0xcd, 0x00, 0x09] && e.carga == carga, || "la respuesta no repite el identificador, la secuencia y la carga".into())?;
    // Un eco con la suma mala no se contesta.
    let mut mala = trama_ip(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, protocolo_ip::ICMP, &icmp);
    let ultimo = mala.len() - 1;
    mala[ultimo] ^= 0xff;
    par.enviar(&mala)?;
    exigir(par.esperar(400, "nada", |t| icmp_visto(t)).is_err(), || "el servicio contestó un eco con la suma de comprobación mala".into())?;
    Ok(dice("le mandó un eco al servicio desde la puerta simulada", "contestó con el mismo identificador, secuencia y carga; el eco con suma mala se ignoró"))
}

fn sockets(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    par.vaciar();
    let socket = r(p.cliente.abrir_udp(PUERTO_PRUEBA, 0), "red: ABRIR_UDP")?;
    exigir(socket.puerto() == PUERTO_PRUEBA, || format!("el socket quedó en el puerto {}", socket.puerto()))?;
    exigir_error(p.cliente.abrir_udp(PUERTO_PRUEBA, 0), ErrorRed::PuertoOcupado, "abrir un puerto ya ocupado")?;
    let efimero = r(p.cliente.abrir_udp(0, 0), "red: ABRIR_UDP (puerto 0)")?;
    exigir(efimero.puerto() >= 1024 && efimero.puerto() != PUERTO_PRUEBA, || format!("el puerto efímero es {}", efimero.puerto()))?;
    detalle.push(format!("puerto efímero elegido por el servicio: {}", efimero.puerto()));
    r(p.cliente.cerrar_udp(efimero), "red: CERRAR_UDP")?;

    // Enviar y ver la trama con su suma.
    r(p.cliente.enviar_udp(&socket, IP_PAR, PUERTO_PAR, b"hola desde Nuvarok"), "red: ENVIAR_UDP")?;
    let u = par.esperar(3000, "el datagrama UDP", |t| {
        udp_visto(t).filter(|u| u.puerto_destino == PUERTO_PAR && u.puerto_origen == PUERTO_PRUEBA && u.ip_destino == IP_PAR)
    })?;
    exigir(u.datos == b"hola desde Nuvarok", || "el datagrama no trae la carga enviada".into())?;
    exigir(u.ip_origen == IP_OFRECIDA && u.eth_destino == MAC_PAR, || "el datagrama no sale de la dirección propia hacia la MAC de la puerta".into())?;
    detalle.push(String::from("enviado: 18 bytes de 10.77.0.50:40000 a 10.77.0.1:7 con la suma UDP bien"));

    // Enviar sin esperar el resultado.
    r(socket.enviar_a(IP_PAR, PUERTO_PAR, b"asincrono"), "red: socket.enviar_a")?;
    par.esperar(3000, "el segundo datagrama", |t| udp_visto(t).filter(|u| u.datos == b"asincrono"))?;

    // Difusión limitada.
    r(p.cliente.enviar_udp(&socket, IP_DIFUSION, 9999, b"difusion"), "red: ENVIAR_UDP a la difusión")?;
    let u = par.esperar(3000, "el datagrama de difusión", |t| udp_visto(t).filter(|u| u.puerto_destino == 9999))?;
    exigir(u.eth_destino == MAC_DIFUSION && u.ip_destino == IP_DIFUSION, || "la difusión no salió a la difusión de Ethernet".into())?;

    // Recibir.
    par.enviar(&trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA, b"respuesta del par"))?;
    let d = r(socket.recibir(plazo_ms(3000)), "red: socket.recibir")?;
    exigir(d.direccion == IP_PAR && d.puerto == PUERTO_PAR, || format!("el datagrama viene de {}:{}", texto_ip(&d.direccion), d.puerto))?;
    exigir(d.local == IP_OFRECIDA && d.puerto_local == PUERTO_PRUEBA, || "el datagrama no dice a qué dirección y puerto propios llegó".into())?;
    exigir(d.datos == b"respuesta del par", || "el datagrama no trae la carga".into())?;
    exigir(u32::from(d.interfaz) == par.id, || format!("el datagrama dice que llegó por la interfaz {}", d.interfaz))?;

    // Un datagrama con la suma mala se descarta y el siguiente bueno sí llega.
    let mut malo = trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA, b"estropeado");
    let carga_udp = 14 + 20 + 8;
    malo[carga_udp] ^= 0xff;
    par.enviar(&malo)?;
    // Un datagrama a un puerto que nadie escucha tampoco llega a ningún lado.
    par.enviar(&trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA + 5, b"a nadie"))?;
    par.enviar(&trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, PUERTO_PAR, PUERTO_PRUEBA, b"bueno"))?;
    let d = r(socket.recibir(plazo_ms(3000)), "red: socket.recibir (después de uno malo)")?;
    exigir(d.datos == b"bueno", || format!("llegó «{}» y debía llegar solo el datagrama bueno", String::from_utf8_lossy(&d.datos)))?;
    exigir(matches!(socket.leer(), Err(ErrorRed::Sistema(Error::DebeEsperar))), || "quedó un datagrama de más en el socket".into())?;

    // Límites.
    let grande = vec![0u8; MAX_CARGA_UDP_FRAGMENTADA + 1];
    exigir_error(p.cliente.enviar_udp(&socket, IP_PAR, PUERTO_PAR, &grande), ErrorRed::DatagramaGrande, "enviar más de lo que cabe aun fragmentado")?;
    let justo = vec![0x5a; MAX_CARGA_UDP];
    r(p.cliente.enviar_udp(&socket, IP_PAR, PUERTO_PAR, &justo), "red: ENVIAR_UDP (el máximo)")?;
    let u = par.esperar(3000, "el datagrama máximo", |t| udp_visto(t).filter(|u| u.datos.len() == MAX_CARGA_UDP))?;
    exigir(u.datos == justo, || "el datagrama máximo llegó alterado".into())?;
    // Cerrar libera el puerto.
    r(p.cliente.cerrar_udp(socket), "red: CERRAR_UDP")?;
    let otra = r(p.cliente.abrir_udp(PUERTO_PRUEBA, 0), "red: ABRIR_UDP (después de cerrar)")?;
    r(p.cliente.cerrar_udp(otra), "red: CERRAR_UDP (segundo)")?;
    // Soltar el socket sin cerrarlo también lo cierra.
    {
        let _suelto = r(p.cliente.abrir_udp(PUERTO_PRUEBA, 0), "red: ABRIR_UDP (para soltarlo)")?;
    }
    let mut libre = false;
    for _ in 0..50 {
        match p.cliente.abrir_udp(PUERTO_PRUEBA, 0) {
            Ok(s) => {
                r(p.cliente.cerrar_udp(s), "red: CERRAR_UDP (tercero)")?;
                libre = true;
                break;
            }
            Err(ErrorRed::PuertoOcupado) => hilo::dormir(Duracion::desde_ms(20)),
            Err(e) => return Err(falla("red: ABRIR_UDP (esperando que quede libre)", e)),
        }
    }
    exigir(libre, || "el puerto no quedó libre un segundo después de soltar el socket".into())?;
    Ok(dice(
        "abrió sockets UDP, envió y recibió datagramas contra el par simulado",
        "envío con suma bien, difusión, máximo de 1472 bytes, recepción con dirección y puerto, suma mala descartada, puerto ocupado y liberado",
    ))
}

fn direccion_fija(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    let nombre = nombre_de(p)?;
    par.vaciar();
    let fija = ConfigFija {
        direccion: [192, 168, 200, 5],
        mascara: [255, 255, 255, 0],
        puerta: [192, 168, 200, 1],
        dns: [[192, 168, 200, 1], [0; 4], [0; 4]],
    };
    r(p.cliente.fijar(par.id, &fija), "red: FIJAR")?;
    let info = esperar_info(&p.cliente, &nombre, 2000, "la dirección fija", |x| x.direccion == fija.direccion)?;
    detalle.push(describir(&info));
    exigir(info.configuracion == configuracion::FIJA && info.estado_dhcp == estado_dhcp::NINGUNO, || {
        format!("configuración {} y estado DHCP {}", info.configuracion, info.estado_dhcp)
    })?;
    par.esperar_arp_gratuito(fija.direccion)?;
    let rutas = r(p.cliente.rutas(), "red: RUTAS")?;
    exigir(rutas.iter().any(|e| e.interfaz == par.id && e.destino == [192, 168, 200, 0] && e.puerta == [0; 4]), || "falta la ruta conectada de la dirección fija".into())?;
    exigir(rutas.iter().any(|e| e.interfaz == par.id && e.destino == [0; 4] && e.puerta == fija.puerta), || "falta la ruta por defecto de la dirección fija".into())?;
    exigir(!rutas.iter().any(|e| e.interfaz == par.id && e.destino == [10, 77, 0, 0]), || "quedó la ruta de la dirección de DHCP".into())?;
    let dns = r(p.cliente.dns(), "red: DNS")?;
    exigir(dns.iter().any(|d| d.direccion == [192, 168, 200, 1] && d.interfaz == par.id) && !dns.iter().any(|d| d.direccion == IP_PAR && d.interfaz == par.id), || {
        "los DNS no son los de la configuración fija".into()
    })?;
    // La pila contesta ARP por la dirección nueva.
    par.enviar(&trama_arp(
        MAC_PROPIA,
        &Arp { operacion: operacion_arp::SOLICITUD, mac_origen: MAC_PAR, ip_origen: [192, 168, 200, 1], mac_destino: [0; 6], ip_destino: fija.direccion },
    ))?;
    par.esperar(3000, "la respuesta ARP de la dirección fija", |t| {
        arp_visto(t).filter(|(_, a)| a.operacion == operacion_arp::RESPUESTA && a.ip_origen == fija.direccion && a.mac_origen == MAC_PROPIA)
    })?;
    // Ping a la propia dirección: no sale por ningún medio.
    par.vaciar();
    let eco = r(p.cliente.ping(fija.direccion, &OpcionesPing::default()), "red: PING a la dirección propia")?;
    exigir(eco.bytes == 32, || format!("el ping local dice {} bytes", eco.bytes))?;
    let (salieron, _) = par.contar_arp([0; 4]);
    exigir(salieron == 0, || format!("el ping a la dirección propia sacó {} tramas por la interfaz", salieron))?;
    let eco127 = r(p.cliente.ping([127, 0, 0, 1], &OpcionesPing::default()), "red: PING a 127.0.0.1")?;
    detalle.push(format!("ping a la dirección propia: {}; a 127.0.0.1: {} (ninguna trama salió)", eco.ida_y_vuelta, eco127.ida_y_vuelta));

    // Quitar la fija: vuelve el DHCP.
    r(p.cliente.quitar_fija(par.id), "red: quitar la dirección fija")?;
    par.dar_direccion()?;
    let info = esperar_info(&p.cliente, &nombre, 3000, "la dirección de DHCP otra vez", |x| x.direccion == IP_OFRECIDA)?;
    exigir(info.configuracion == configuracion::DHCP, || "la interfaz no volvió a DHCP".into())?;
    par.esperar_arp_gratuito(IP_OFRECIDA)?;
    Ok(dice(
        "fijó 192.168.200.5/24, comprobó rutas, DNS, ARP y ping local, y volvió a DHCP",
        "la dirección fija reemplazó a la de DHCP y al quitarla el servicio pidió otra y la obtuvo",
    ))
}

/// Espera avisos del servicio hasta ver los pedidos (en cualquier orden).
fn esperar_avisos(s: &Suscripcion, ms: u64, que: &str, pedidos: &mut Vec<(u32, u64)>, id: u32) -> Result<(), Falla> {
    let limite = plazo_ms(ms);
    while !pedidos.is_empty() {
        let e = match s.esperar(limite) {
            Ok(e) => e,
            Err(ErrorRed::Sistema(Error::PlazoVencido)) => {
                return Err(Falla::texto(format!("en {} ms no llegaron los avisos de {}; faltan {:?}", ms, que, pedidos)));
            }
            Err(e) => return Err(falla("red: esperar un aviso", e)),
        };
        if e.interfaz == id {
            pedidos.retain(|(t, v)| !(*t == e.tipo && (*v == e.valor || *v == u64::MAX)));
        }
    }
    Ok(())
}

fn enlace_hotplug(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par(p)?;
    let nombre = nombre_de(p)?;
    let suscripcion = r(p.cliente.suscribir(), "red: SUSCRIBIR")?;
    par.vaciar();
    // El cable se va.
    r(par.ext.informar_enlace(false, 0, 0), "red: informar la caída del enlace")?;
    let mut pedidos = vec![(evento::ENLACE, 0u64), (evento::DIRECCION, 0u64)];
    esperar_avisos(&suscripcion, 3000, "la caída del enlace (ENLACE 0 y DIRECCION 0)", &mut pedidos, par.id)?;
    let info = esperar_info(&p.cliente, &nombre, 2000, "el estado sin enlace", |x| x.enlace == 0)?;
    detalle.push(describir(&info));
    exigir(info.direccion == [0; 4] && info.estado_dhcp == estado_dhcp::SIN_ENLACE, || "sin enlace debía perder la dirección de DHCP y quedar en SIN_ENLACE".into())?;
    exigir(info.cambios_enlace >= 2, || format!("la interfaz cuenta {} cambios de enlace", info.cambios_enlace))?;
    let rutas = r(p.cliente.rutas(), "red: RUTAS")?;
    exigir(!rutas.iter().any(|e| e.interfaz == par.id), || "sin enlace no debe quedar ninguna ruta de la interfaz".into())?;
    let socket = r(p.cliente.abrir_udp(PUERTO_PRUEBA, par.id), "red: ABRIR_UDP en la interfaz sin enlace")?;
    exigir_error(p.cliente.enviar_udp(&socket, IP_PAR, PUERTO_PAR, b"x"), ErrorRed::SinEnlace, "enviar sin enlace")?;
    r(p.cliente.cerrar_udp(socket), "red: CERRAR_UDP")?;
    // El cable vuelve.
    r(par.ext.informar_enlace(true, 100, 1), "red: informar el regreso del enlace")?;
    par.dar_direccion()?;
    let mut pedidos = vec![
        (evento::ENLACE, 1u64),
        (evento::DIRECCION, u64::from(u32::from_be_bytes(IP_OFRECIDA))),
    ];
    esperar_avisos(&suscripcion, 3000, "el regreso del enlace (ENLACE 1 y DIRECCION)", &mut pedidos, par.id)?;
    let info = esperar_info(&p.cliente, &nombre, 2000, "la dirección después del regreso", |x| x.direccion == IP_OFRECIDA)?;
    exigir(info.enlace == 1 && info.velocidad == 100 && info.duplex == 1, || "el enlace que volvió no es 100 Mbit/s half".into())?;
    detalle.push(describir(&info));
    Ok(dice(
        "informó la caída y el regreso del enlace de la interfaz externa",
        "perdió dirección y rutas, avisó a los suscriptores, rechazó el envío con SinEnlace y al volver pidió dirección otra vez",
    ))
}

fn retiro(p: &mut Prueba) -> R {
    let par = p.par.take().ok_or_else(|| Falla::texto("no hay interfaz externa que retirar"))?;
    let id = par.id;
    drop(par);
    let mut ausente = false;
    for _ in 0..100 {
        let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
        if !lista.iter().any(|i| i.id == id) {
            ausente = true;
            break;
        }
        hilo::dormir(Duracion::desde_ms(20));
    }
    exigir(ausente, || "la interfaz externa sigue en la lista dos segundos después de cerrar su canal".into())?;
    exigir_error(p.cliente.detalle(id), ErrorRed::InterfazInexistente, "detalle de la interfaz retirada")?;
    let rutas = r(p.cliente.rutas(), "red: RUTAS")?;
    exigir(!rutas.iter().any(|e| e.interfaz == id), || "quedaron rutas de la interfaz retirada".into())?;
    let id_proceso = p.proceso;
    Ok(dice(
        "cerró el canal de tramas de la interfaz externa",
        format!("el servicio (proceso {}) la quitó con sus rutas y sigue atendiendo", id_proceso),
    ))
}
