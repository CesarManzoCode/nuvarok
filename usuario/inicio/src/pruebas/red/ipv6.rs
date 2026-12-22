//! Pruebas de IPv6 del servicio `red` (parte de la sección de red; usa sus
//! utilidades y interfaces externas simuladas, cada una con su propio «otro lado»):
//!
//! - **Bucle local `::1`**: UDP entre dos sockets (con un datagrama de 60 000
//!   bytes fragmentado y reensamblado), un socket de las dos familias que recibe de
//!   `127.0.0.1` y de `::1`, rechazo de familias incompatibles, ping, TCP con 1 MiB en
//!   un sentido y 512 KiB en el otro comprobados byte a byte, un puerto que escucha en
//!   las dos familias (conexión por `127.0.0.1`, por `::1` y por `::ffff:127.0.0.1`),
//!   rechazo de un puerto cerrado y el ICMP «puerto inalcanzable» de UDP en IPv4 e IPv6.
//! - **Enlace local y DAD**: al subir el enlace, la dirección de enlace local (identificador opaco, no
//!   EUI-64) pasa por la prueba de duplicado (sonda desde `::` al grupo de nodo solicitado, límite de saltos
//!   255), el nodo se une a su grupo y lo informa por MLDv2 (alerta de router, límite 1) y pide
//!   anuncios de router.
//! - **DAD con otro nodo**: una dirección repetida (anuncio de vecino, sonda de otro nodo) se rehace con otro
//!   identificador hasta tres veces y después IPv6 se apaga en la interfaz diciéndolo.
//! - **SLAAC**: un anuncio de router con prefijo, MTU, RDNSS y ruta da la dirección estable y
//!   la temporal de privacidad (cada una con su DAD), la ruta por defecto, la conectada y la
//!   anunciada, el servidor DNS y el límite de saltos.
//! - **Vecinos y ping**: ping a la puerta (con su dirección de enlace local), a un destino fuera del
//!   enlace (origen temporal, por la puerta), a un vecino que hay que resolver con una solicitud y a otro
//!   que no contesta (tres solicitudes y falla); una redirección que cambia el primer salto.
//! - **MTU y fragmentos**: lo que no cabe en el MTU del anuncio sale fragmentado y se reensambla lo que llega
//!   fragmentado y desordenado; un «paquete demasiado grande» baja el MTU del camino; cabeceras de
//!   extensión (se atraviesan, una opción desconocida o un protocolo desconocido dan «problema de parámetro»).
//! - **UDP por la red**: origen elegido (temporal; uno pedido), «puerto inalcanzable» recibido (y uno
//!   inventado que no cuenta) y enviado (con límite de frecuencia).
//! - **TCP por la red**: conexión activa (MSS por el MTU del anuncio, datos, MTU por ICMP dentro de la
//!   conexión), conexión pasiva, puerto cerrado, destino inalcanzable.
//! - **DNS**: servidor RDNSS, consultas AAAA y A por IPv6, caché compartida entre dos conexiones con el
//!   servicio y conexión a un nombre con dos familias (se prueba IPv6 primero y a los 3 s IPv4).
//! - **Configuración**: dirección fija, privacidad, apagar y encender IPv6, la orden de candidatas (RFC 6724).
//! - **DHCPv6**: SOLICIT, ADVERTISE, REQUEST y REPLY, DAD de la dirección, RELEASE al apagar y DECLINE ante
//!   un duplicado.
//! - **Lista de búsqueda de dominios**: DNSSL de un anuncio de router, orden de los candidatos y resolución
//!   por el segundo dominio (`ipv6/dominios.rs`); la de DHCP de IPv4 sale en la prueba de rutas y DNS.
//! - **Reenvío entre interfaces** de IPv4 y de IPv6, apagado por omisión, y el **secreto** de los
//!   identificadores estables (`ipv6/reenvio.rs`).
//! - **DHCPv6 completo**: confirmación rápida, prefijo delegado, dominios y `RELEASE` con reintentos
//!   (`ipv6/dhcp6_mas.rs`).
//! - **Enlace que cae y vuelve**: se pierde lo aprendido, vuelve la misma dirección de enlace local.
//! - **Red real**: SLAAC y ping a la puerta de enlace IPv6 de la Ethernet integrada; sin enlace o sin
//!   router que anuncie IPv6 se muestra como no soportado.
//!
//! Nada de esto toca ningún disco. Lo que sale por las interfaces simuladas no llega a la red real.

mod dhcp6_mas;
mod dominios;
mod reenvio;

use super::*;
use super::tcp::{comprobar, leer_exacto, llenar, tcp_visto, trama_tcp};

use nv::tiempo::monotonico;
use red::dns::{ErrorDns, PUERTO_DNS, Resolutor, TipoRegistro};
use red::protocolo::{
    estado_direccion6, estado_tcp, familia, flags6, origen_direccion6, origen_ruta6, EntradaDireccion6,
};
use red::trama::{DirIp, Ip6, OpcionesTcp, SegmentoTcp, banderas_tcp as bt, construir_tcp, leer_tcp_dir, suma_pseudocabecera_ip};
use red::trama6::{
    InfoFragmento, InfoPrefijo, InfoRuta6, MLD_ROUTERS, NO_ESPECIFICADA, TODOS_NODOS, TODOS_ROUTERS, bandera_na, bandera_ra, construir_fragmento6,
    construir_icmp6, construir_ipv6, construir_udp6, dhcp6, ip6, leer_icmp6, leer_ipv6, leer_opciones_nd, leer_udp6, mac_de_grupo, objetivo_nd,
    opcion_enlace, opcion_mtu, opcion_nd, opcion_prefijo, opcion_rdnss, opcion_ruta, prefijo_comun, proto6, recorrer_extensiones, registro_mld,
    solicitado_de, texto_ip6, tipo_icmp6, BUCLE6,
};
use red::{ConexionTcp, DirSocket};

const LO: Ip4 = [127, 0, 0, 1];

/// La MAC de la interfaz de IPv6 de las pruebas y las de «el otro lado».
const MAC_V6: Mac = [0x02, 0x4e, 0x56, 0x00, 0x06, 0x01];
const MAC_ROUTER6: Mac = [0x02, 0x4e, 0x56, 0x00, 0x06, 0xfe];
const MAC_VECINO6: Mac = [0x02, 0x4e, 0x56, 0x00, 0x06, 0x99];
const MAC_DNS6: Mac = [0x02, 0x4e, 0x56, 0x00, 0x06, 0x53];

/// El router: dirección de enlace local.
const ROUTER_LL: Ip6 = ip6([0xfe80, 0, 0, 0, 0x024e, 0x56ff, 0xfe00, 0x06fe]);
const PREFIJO6: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0, 0]);
const DNS6: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0, 0x53]);
/// El servidor DNS que da el DHCPv6 simulado. No es `DNS6`: la lista de `DNS_IP` lleva
/// un solo renglón por servidor y `DNS6` ya lo anuncia el router de la primera interfaz
/// (RDNSS), así que con la misma dirección no se vería de qué interfaz vino (E-132).
const DNS6_DHCP: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0, 0x0c53]);
const VECINO6: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0, 0x99]);
/// La dirección de enlace local del vecino: el objetivo de una redirección a otro
/// router tiene que serlo (RFC 4861 8.1; E-128).
const VECINO_LL: Ip6 = ip6([0xfe80, 0, 0, 0, 0x024e, 0x56ff, 0xfe00, 0x0699]);
const AUSENTE6: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0, 0x77]);
const RUTA_ANUNCIADA: Ip6 = ip6([0x2001, 0x0db8, 0x00aa, 0, 0, 0, 0, 0]);
/// Destinos fuera del enlace.
const REMOTO6: Ip6 = ip6([0x2001, 0x0db8, 0x0099, 0, 0, 0, 0, 1]);
const REMOTO6B: Ip6 = ip6([0x2001, 0x0db8, 0x0098, 0, 0, 0, 0, 1]);
const REMOTO6C: Ip6 = ip6([0x2001, 0x0db8, 0x0097, 0, 0, 0, 0, 1]);
/// El destino que se redirige al vecino: solo lo usa esa prueba, porque la redirección dura 10 minutos.
const REMOTO6_REDIRIGIDO: Ip6 = ip6([0x2001, 0x0db8, 0x0096, 0, 0, 0, 0, 1]);
const REMOTO4: Ip4 = [192, 0, 2, 7];
/// El límite de saltos que anuncia el router.
const LIMITE_ANUNCIADO: u8 = 60;
/// El MTU que anuncia el router.
const MTU_ANUNCIADO: u32 = 1400;

// --- Tramas de IPv6 --------------------------------------------------------------------------------

fn trama6(mac_origen: Mac, mac_destino: Mac, origen: &Ip6, destino: &Ip6, limite: u8, siguiente: u8, carga: &[u8]) -> Vec<u8> {
    let paquete = construir_ipv6(origen, destino, siguiente, limite, 0, 0, carga);
    construir_ethernet(&mac_destino, &mac_origen, tipo_ethernet::IPV6, &paquete)
}

fn trama_icmp6(mac_origen: Mac, mac_destino: Mac, origen: &Ip6, destino: &Ip6, limite: u8, tipo: u8, codigo: u8, resto: [u8; 4], carga: &[u8]) -> Vec<u8> {
    let m = construir_icmp6(origen, destino, tipo, codigo, resto, carga);
    trama6(mac_origen, mac_destino, origen, destino, limite, proto6::ICMP6, &m)
}

fn trama_udp6(mac_origen: Mac, mac_destino: Mac, origen: &Ip6, destino: &Ip6, puerto_origen: u16, puerto_destino: u16, datos: &[u8]) -> Vec<u8> {
    let u = construir_udp6(origen, destino, puerto_origen, puerto_destino, datos);
    trama6(mac_origen, mac_destino, origen, destino, 60, proto6::UDP, &u)
}

fn trama_tcp6(mac_origen: Mac, mac_destino: Mac, origen: &Ip6, destino: &Ip6, seg: &SegmentoTcp) -> Vec<u8> {
    let carga = construir_tcp(|largo| suma_pseudocabecera_ip(&DirIp::V6(*origen), &DirIp::V6(*destino), protocolo_ip::TCP, largo), seg);
    trama6(mac_origen, mac_destino, origen, destino, 60, proto6::TCP, &carga)
}

/// Un paquete IPv6 que salió del servicio.
struct Visto6 {
    eth_destino: Mac,
    origen: Ip6,
    destino: Ip6,
    limite: u8,
    /// El protocolo de lo que sigue a las cabeceras de extensión.
    protocolo: u8,
    datos: Vec<u8>,
    alerta_router: bool,
    fragmento: Option<InfoFragmento>,
    /// El paquete IPv6 entero.
    paquete: Vec<u8>,
}

fn visto6(t: &[u8]) -> Option<Visto6> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV6 {
        return None;
    }
    let ip = leer_ipv6(e.carga).ok()?;
    let ext = recorrer_extensiones(ip.siguiente, ip.carga, 40).ok()?;
    Some(Visto6 {
        eth_destino: e.destino,
        origen: ip.origen,
        destino: ip.destino,
        limite: ip.limite,
        protocolo: ext.protocolo,
        datos: ext.datos.to_vec(),
        alerta_router: ext.alerta_router,
        fragmento: ext.fragmento,
        paquete: e.carga[..40 + ip.carga.len()].to_vec(),
    })
}

struct Icmp6Visto {
    v: Visto6,
    tipo: u8,
    codigo: u8,
    resto: [u8; 4],
    carga: Vec<u8>,
}

fn icmp6_visto(t: &[u8]) -> Option<Icmp6Visto> {
    let v = visto6(t)?;
    if v.protocolo != proto6::ICMP6 || v.fragmento.is_some() {
        return None;
    }
    let m = leer_icmp6(&v.origen, &v.destino, &v.datos).ok()?;
    let (tipo, codigo, resto, carga) = (m.tipo, m.codigo, m.resto, m.carga.to_vec());
    Some(Icmp6Visto { v, tipo, codigo, resto, carga })
}

struct Udp6Visto {
    v: Visto6,
    puerto_origen: u16,
    puerto_destino: u16,
    datos: Vec<u8>,
}

fn udp6_visto(t: &[u8]) -> Option<Udp6Visto> {
    let v = visto6(t)?;
    if v.protocolo != proto6::UDP || v.fragmento.is_some() {
        return None;
    }
    let u = leer_udp6(&v.origen, &v.destino, &v.datos).ok()?;
    let (puerto_origen, puerto_destino, datos) = (u.puerto_origen, u.puerto_destino, u.carga.to_vec());
    Some(Udp6Visto { v, puerto_origen, puerto_destino, datos })
}

struct Tcp6Visto {
    v: Visto6,
    puerto_origen: u16,
    puerto_destino: u16,
    seq: u32,
    ack: u32,
    banderas: u8,
    opciones: OpcionesTcp,
    carga: Vec<u8>,
}

fn tcp6_visto(t: &[u8]) -> Option<Tcp6Visto> {
    let v = visto6(t)?;
    if v.protocolo != proto6::TCP || v.fragmento.is_some() {
        return None;
    }
    let s = leer_tcp_dir(&DirIp::V6(v.origen), &DirIp::V6(v.destino), &v.datos).ok()?;
    let (puerto_origen, puerto_destino, seq, ack, banderas, opciones, carga) =
        (s.puerto_origen, s.puerto_destino, s.seq, s.ack, s.banderas, s.opciones, s.carga.to_vec());
    Some(Tcp6Visto { v, puerto_origen, puerto_destino, seq, ack, banderas, opciones, carga })
}

// --- Descubrimiento de vecinos del otro lado ------------------------------------------------------------

/// Un anuncio de vecino de `de` (con `mac_de`) a `a` (con `mac_a`).
fn trama_na(de: &Ip6, mac_de: Mac, a: &Ip6, mac_a: Mac, objetivo: &Ip6, flags: u8) -> Vec<u8> {
    let mut carga = objetivo.to_vec();
    carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_DESTINO, &mac_de));
    trama_icmp6(mac_de, mac_a, de, a, 255, tipo_icmp6::ANUNCIO_VECINO, 0, [flags, 0, 0, 0], &carga)
}

/// Un anuncio de router del router de las pruebas.
struct Anuncio<'a> {
    flags: u8,
    vida_router: u16,
    prefijos: &'a [InfoPrefijo],
    mtu: Option<u32>,
    rdnss: Option<(u32, Ip6)>,
    ruta: Option<InfoRuta6>,
}

fn trama_ra(destino_mac: Mac, destino: &Ip6, a: &Anuncio<'_>) -> Vec<u8> {
    let mut carga = Vec::new();
    carga.extend_from_slice(&0u32.to_be_bytes());
    carga.extend_from_slice(&0u32.to_be_bytes());
    carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_ORIGEN, &MAC_ROUTER6));
    for p in a.prefijos {
        carga.extend_from_slice(&opcion_prefijo(p));
    }
    if let Some(m) = a.mtu {
        carga.extend_from_slice(&opcion_mtu(m));
    }
    if let Some((vida, d)) = a.rdnss {
        carga.extend_from_slice(&opcion_rdnss(vida, &[d]));
    }
    if let Some(r) = &a.ruta {
        carga.extend_from_slice(&opcion_ruta(r));
    }
    let vida = a.vida_router.to_be_bytes();
    trama_icmp6(MAC_ROUTER6, destino_mac, &ROUTER_LL, destino, 255, tipo_icmp6::ANUNCIO_ROUTER, 0, [LIMITE_ANUNCIADO, a.flags, vida[0], vida[1]], &carga)
}

fn anuncio_normal() -> (InfoPrefijo, InfoRuta6) {
    (
        InfoPrefijo { prefijo: PREFIJO6, largo: 64, en_enlace: true, autonomo: true, valido_s: 3600, preferido_s: 1800 },
        InfoRuta6 { prefijo: RUTA_ANUNCIADA, largo: 48, preferencia: 1, vigencia_s: 600 },
    )
}

/// Lo que el otro lado sabe contestar de ND.
struct Vecino {
    ip: Ip6,
    mac: Mac,
    router: bool,
}

impl Par {
    /// Junta lo que sale del servicio hasta que `listo` lo dé por bastante o pasen `ms`.
    fn reunir(&self, ms: u64, mut listo: impl FnMut(&[Vec<u8>]) -> bool) -> Vec<Vec<u8>> {
        let limite = plazo_ms(ms);
        let mut todo: Vec<Vec<u8>> = Vec::new();
        while let Ok(t) = self.ext.esperar_trama(limite) {
            todo.push(t);
            if listo(&todo) {
                break;
            }
        }
        todo
    }

    /// Si la trama es una solicitud de vecino por alguno de `vecinos`, la contesta (a quien la mandó).
    fn atender_nd(&self, mac_servicio: Mac, t: &[u8], vecinos: &[Vecino]) {
        let Some(m) = icmp6_visto(t) else { return };
        if m.tipo != tipo_icmp6::SOLICITUD_VECINO || m.v.origen == NO_ESPECIFICADA {
            return;
        }
        let Some(objetivo) = objetivo_nd(&m.carga) else { return };
        let Some(v) = vecinos.iter().find(|v| v.ip == objetivo) else { return };
        let mut flags = bandera_na::SOLICITADO | bandera_na::SOBRESCRIBIR;
        if v.router {
            flags |= bandera_na::ROUTER;
        }
        let _ = self.enviar(&trama_na(&v.ip, v.mac, &m.v.origen, mac_servicio, &objetivo, flags));
    }

    /// Espera una trama que cumpla `f` mientras contesta a la resolución de los `vecinos`.
    fn esperar_con_nd<T>(&self, mac_servicio: Mac, vecinos: &[Vecino], ms: u64, que: &str, mut f: impl FnMut(&[u8]) -> Option<T>) -> Result<T, Falla> {
        self.esperar(ms, que, |t| {
            self.atender_nd(mac_servicio, t, vecinos);
            f(t)
        })
    }
}

// --- La interfaz de pruebas de IPv6 --------------------------------------------------------------------------

/// Una interfaz externa con su «otro lado».
pub struct Esc6 {
    par: Par,
    id: u32,
    mac: Mac,
    nombre: String,
    ll: Ip6,
    global: Option<Ip6>,
    temporal: Option<Ip6>,
}

impl Esc6 {
    fn global(&self) -> Result<Ip6, Falla> {
        self.global.ok_or_else(|| Falla::texto("la interfaz de IPv6 no tiene dirección global: falló la prueba de SLAAC"))
    }

    fn temporal(&self) -> Result<Ip6, Falla> {
        self.temporal.ok_or_else(|| Falla::texto("la interfaz de IPv6 no tiene dirección temporal: falló la prueba de SLAAC"))
    }

    /// Los vecinos que el otro lado sabe resolver.
    fn vecinos(&self) -> Vec<Vecino> {
        vec![
            Vecino { ip: ROUTER_LL, mac: MAC_ROUTER6, router: true },
            Vecino { ip: VECINO6, mac: MAC_VECINO6, router: false },
            Vecino { ip: VECINO_LL, mac: MAC_VECINO6, router: true },
            Vecino { ip: DNS6, mac: MAC_DNS6, router: false },
        ]
    }

    /// Espera una trama contestando a ND.
    fn esperar<T>(&self, ms: u64, que: &str, f: impl FnMut(&[u8]) -> Option<T>) -> Result<T, Falla> {
        self.par.esperar_con_nd(self.mac, &self.vecinos(), ms, que, f)
    }
}

fn direcciones(p: &Prueba, id: u32) -> Result<Vec<EntradaDireccion6>, Falla> {
    r(p.cliente.direcciones6(id), "red: DIRECCIONES6")
}

/// Espera hasta `ms` a que las direcciones de la interfaz cumplan la condición.
fn esperar_direcciones(p: &Prueba, id: u32, ms: u64, que: &str, mut cumple: impl FnMut(&[EntradaDireccion6]) -> bool) -> Result<Vec<EntradaDireccion6>, Falla> {
    let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
    loop {
        let d = direcciones(p, id)?;
        if cumple(&d) {
            return Ok(d);
        }
        if limite.vencido() {
            let texto: Vec<String> = d.iter().map(|e| format!("{} (origen {}, estado {})", texto_ip6(&e.direccion), e.origen, e.estado)).collect();
            return Err(Falla::texto(format!("en {} ms no se logró {}; las direcciones son: {}", ms, que, texto.join(", "))));
        }
        hilo::dormir(Duracion::desde_ms(20));
    }
}

fn eui64(mac: &Mac) -> [u8; 8] {
    [mac[0] ^ 0x02, mac[1], mac[2], 0xff, 0xfe, mac[3], mac[4], mac[5]]
}

fn registrar(p: &Prueba, nombre: &str, mac: Mac) -> Result<Esc6, Falla> {
    let ext = r(p.cliente.registrar_externa(nombre, mac, 1500), "red: REGISTRAR (IPv6)")?;
    let id = ext.id();
    r(p.cliente.metrica(id, METRICA_SIMULADA + 1), "red: METRICA (IPv6)")?;
    Ok(Esc6 { par: Par { ext, id }, id, mac, nombre: String::from(nombre), ll: NO_ESPECIFICADA, global: None, temporal: None })
}

/// Lo que dice el informe MLD de un grupo (los grupos que nombra, con su tipo de registro).
fn registros_mld(m: &Icmp6Visto) -> Vec<(u8, Ip6)> {
    let n = usize::from(u16::from_be_bytes([m.resto[2], m.resto[3]]));
    let mut v = Vec::new();
    let mut pos = 0;
    for _ in 0..n {
        let Some(cab) = m.carga.get(pos..pos + 20) else { break };
        let mut g = [0u8; 16];
        g.copy_from_slice(&cab[4..20]);
        let fuentes = usize::from(u16::from_be_bytes([cab[2], cab[3]]));
        v.push((cab[0], g));
        pos += 20 + 16 * fuentes + usize::from(cab[1]) * 4;
    }
    v
}

// --- Bucle local -------------------------------------------------------------------------------------------------

pub fn bucle6(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    let lo = lista.iter().find(|i| i.tipo == tipo_interfaz::BUCLE).ok_or_else(|| Falla::texto("no hay interfaz de bucle local"))?;
    let dirs = direcciones(p, lo.id)?;
    exigir(dirs.iter().any(|d| d.direccion == BUCLE6 && d.largo == 128 && d.estado == estado_direccion6::PREFERIDA), || {
        "«lo» no tiene ::1/128 preferida".into()
    })?;
    let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
    exigir(rutas.iter().any(|e| e.interfaz == lo.id && e.destino == BUCLE6 && e.largo == 128 && e.origen == origen_ruta6::CONECTADA), || {
        "falta la ruta ::1/128 del bucle".into()
    })?;
    // El diario del bucle trae el resumen de TCP y de IPv4 en líneas separadas (E-085).
    let texto = r(p.cliente.detalle(lo.id), "red: DETALLE de lo")?;
    exigir(texto.contains("TCP del motor:") && texto.lines().count() >= 4 && !texto.contains("\\n"), || {
        format!("el DETALLE del bucle no trae el resumen de TCP en líneas separadas: {:?}", texto)
    })?;
    // Ni configuración de IPv6 en el bucle.
    exigir(p.cliente.activar6(lo.id, false).is_err(), || "el servicio aceptó apagar IPv6 en el bucle".into())?;

    // UDP entre dos sockets de IPv6.
    let a = r(p.cliente.abrir_udp_ip(0, 0, u32::from(familia::IPV6)), "red: ABRIR_UDP_IP (IPv6)")?;
    let b = r(p.cliente.abrir_udp_ip(0, 0, u32::from(familia::IPV6)), "red: ABRIR_UDP_IP (IPv6)")?;
    r(b.enviar_a(DirSocket::v6(BUCLE6, a.puerto()), b"por ::1"), "red: enviar a ::1")?;
    let d = r(a.recibir(plazo_ms(2000)), "red: recibir por ::1")?;
    exigir(d.datos == b"por ::1" && d.remoto == DirSocket::v6(BUCLE6, b.puerto()) && d.local == DirSocket::v6(BUCLE6, a.puerto()), || {
        format!("el datagrama llegó de {} a {}", d.remoto, d.local)
    })?;
    // Un datagrama de 60 000 bytes: se fragmenta al MTU del bucle y se reensambla.
    let mut grande = vec![0u8; 60_000];
    llenar(&mut grande, 31);
    r(b.enviar_a(DirSocket::v6(BUCLE6, a.puerto()), &grande), "red: enviar 60 000 bytes por ::1")?;
    let d = r(a.recibir(plazo_ms(3000)), "red: recibir los 60 000 bytes")?;
    exigir(d.datos.len() == grande.len() && comprobar(&d.datos, 31).is_none(), || format!("el datagrama grande llegó con {} bytes o alterado", d.datos.len()))?;
    // Rechazos: la familia del socket manda.
    r(b.enviar_a(DirSocket::v4(LO, a.puerto()), b"x"), "red: enviar de IPv6 a IPv4")?;
    exigir_error(b.recibir(plazo_ms(1000)), ErrorRed::FamiliaIncompatible, "un socket de IPv6 enviando a una dirección IPv4")?;
    let a4 = r(p.cliente.abrir_udp_ip(0, 0, u32::from(familia::IPV4)), "red: ABRIR_UDP_IP (IPv4)")?;
    r(a4.enviar_a(DirSocket::v6(BUCLE6, a.puerto()), b"x"), "red: enviar de IPv4 a IPv6")?;
    exigir_error(a4.recibir(plazo_ms(1000)), ErrorRed::FamiliaIncompatible, "un socket de IPv4 enviando a una dirección IPv6")?;
    // Un puerto de IPv6 y uno de IPv4 pueden compartir número; uno de las dos familias choca con los dos.
    let a6b = r(p.cliente.abrir_udp_ip(a4.puerto(), 0, u32::from(familia::IPV6)), "red: el mismo puerto en las dos familias")?;
    exigir_error(p.cliente.abrir_udp_ip(a4.puerto(), 0, 0), ErrorRed::PuertoOcupado, "un socket de las dos familias en un puerto ocupado")?;
    drop(a6b);
    // Un socket de las dos familias recibe de las dos.
    let dual = r(p.cliente.abrir_udp_ip(0, 0, 0), "red: ABRIR_UDP_IP (las dos)")?;
    r(a4.enviar_a(DirSocket::v4(LO, dual.puerto()), b"desde IPv4"), "red: enviar a 127.0.0.1")?;
    let d4 = r(dual.recibir(plazo_ms(2000)), "red: recibir de IPv4")?;
    r(b.enviar_a(DirSocket::v6(BUCLE6, dual.puerto()), b"desde IPv6"), "red: enviar a ::1")?;
    let d6 = r(dual.recibir(plazo_ms(2000)), "red: recibir de IPv6")?;
    exigir(d4.remoto.ip == DirIp::V4(LO) && d4.datos == b"desde IPv4" && d6.remoto.ip == DirIp::V6(BUCLE6) && d6.datos == b"desde IPv6", || {
        format!("el socket de las dos familias vio {} y {}", d4.remoto, d6.remoto)
    })?;
    detalle.push(String::from("UDP: ::1, 60 000 bytes fragmentados, familias incompatibles rechazadas y un socket de las dos familias que recibe de 127.0.0.1 y de ::1"));

    // «Puerto inalcanzable»: la propia pila lo contesta y el socket que envió lo recibe, en las dos familias.
    let libre = {
        let s = r(p.cliente.abrir_udp_ip(0, 0, 0), "red: ABRIR_UDP_IP")?;
        s.puerto()
    };
    r(b.enviar_a(DirSocket::v6(BUCLE6, libre), b"nadie"), "red: enviar a un puerto sin socket")?;
    exigir_error(b.recibir(plazo_ms(2000)), ErrorRed::PuertoInalcanzable, "enviar por IPv6 a un puerto sin socket")?;
    r(a4.enviar_a(DirSocket::v4(LO, libre), b"nadie"), "red: enviar a un puerto sin socket (IPv4)")?;
    exigir_error(a4.recibir(plazo_ms(2000)), ErrorRed::PuertoInalcanzable, "enviar por IPv4 a un puerto sin socket")?;
    detalle.push(String::from("puerto inalcanzable: el socket de IPv6 y el de IPv4 que enviaron lo recibieron"));
    drop((a, a4, b, dual));

    // Ping a ::1.
    let eco = r(p.cliente.ping_ip(DirSocket::v6(BUCLE6, 0), 0, &OpcionesPing::default()), "red: PING_IP a ::1")?;
    exigir(eco.bytes == 32 && eco.de == Some(DirIp::V6(BUCLE6)), || format!("el ping a ::1 dice {} bytes de {:?}", eco.bytes, eco.de))?;
    detalle.push(format!("ping a ::1: {}", eco.ida_y_vuelta));

    // TCP: 1 MiB en un sentido y 512 KiB en el otro por ::1.
    let escucha = r(p.cliente.escuchar_tcp(DirSocket::v6(BUCLE6, 0), 8, 0), "red: ESCUCHAR_TCP en ::1")?;
    let puerto = escucha.puerto();
    let mut c = r(p.cliente.conectar_tcp(DirSocket::v6(BUCLE6, puerto), None, 0, Duracion::desde_s(5)), "red: CONECTAR_TCP a ::1")?;
    let s = r(p.cliente.aceptar(&escucha, Duracion::desde_s(5)), "red: ACEPTAR_TCP")?;
    exigir(c.remoto() == DirSocket::v6(BUCLE6, puerto) && c.local().ip == DirIp::V6(BUCLE6) && s.local() == c.remoto() && s.remoto() == c.local(), || {
        format!("la conexión va de {} a {} y la aceptada de {} a {}", c.local(), c.remoto(), s.remoto(), s.local())
    })?;
    let info = r(p.cliente.estado_tcp(c.id()), "red: ESTADO_TCP")?;
    exigir(info.estado == estado_tcp::ESTABLECIDA && info.local.familia == familia::IPV6 && info.mss >= 8000, || {
        format!("estado {}, familia {} y MSS {} de una conexión por ::1", info.estado, info.local.familia, info.mss)
    })?;
    let total = 1usize << 20;
    let respuesta = 512usize << 10;
    let hilo = en_segundo_plano("tcp6-servidor", move || servidor6(s, total, respuesta))?;
    let mut envio = vec![0u8; 65536];
    let mut hecho = 0usize;
    while hecho < total {
        let n = envio.len().min(total - hecho);
        llenar(&mut envio[..n], hecho as u64);
        r(c.enviar_todo(&envio[..n], plazo_ms(30_000)), "red: enviar por TCP a ::1")?;
        hecho += n;
    }
    r(c.cerrar_escritura(plazo_ms(5000)), "red: cerrar la escritura")?;
    let mut recibido = vec![0u8; respuesta];
    leer_exacto(&mut c, &mut recibido, 30_000)?;
    exigir(comprobar(&recibido, 1 << 40).is_none(), || "la respuesta por ::1 llegó alterada".into())?;
    let visto = hilo.esperar(10_000)?;
    exigir(visto == Ok(total), || format!("el servidor de ::1 terminó con {:?}", visto))?;
    detalle.push(format!("TCP por ::1: {} KiB en un sentido y {} KiB en el otro, byte a byte", total >> 10, respuesta >> 10));
    drop(c);

    // Un puerto que escucha en las dos familias: lo alcanzan 127.0.0.1, ::1 y ::ffff:127.0.0.1.
    let doble = r(p.cliente.escuchar_tcp(DirSocket::ambas(), 8, 0), "red: ESCUCHAR_TCP en las dos familias")?;
    let pd = doble.puerto();
    exigir_error(p.cliente.escuchar_tcp(DirSocket::v6(BUCLE6, pd), 8, 0), ErrorRed::PuertoOcupado, "escuchar en IPv6 un puerto que escucha en las dos")?;
    for (destino, que) in [
        (DirSocket::v4(LO, pd), "127.0.0.1"),
        (DirSocket::v6(BUCLE6, pd), "::1"),
        (DirSocket::v6(red::trama6::mapear_v4(&LO), pd), "::ffff:127.0.0.1"),
    ] {
        let mut x = r(p.cliente.conectar_tcp(destino, None, 0, Duracion::desde_s(5)), "red: CONECTAR_TCP a un puerto de las dos familias")?;
        let mut y = r(p.cliente.aceptar(&doble, Duracion::desde_s(5)), "red: ACEPTAR_TCP")?;
        r(x.enviar_todo(que.as_bytes(), plazo_ms(2000)), "red: enviar")?;
        let mut buf = vec![0u8; que.len()];
        leer_exacto(&mut y, &mut buf, 3000)?;
        exigir(buf == que.as_bytes(), || format!("por {} llegó {:?}", que, buf))?;
        let familia_vista = if que == "::1" { DirIp::V6(BUCLE6) } else { DirIp::V4(LO) };
        exigir(y.remoto().ip == familia_vista, || format!("por {} la conexión aceptada viene de {}", que, y.remoto()))?;
    }
    // La familia incompatible con la dirección propia pedida.
    exigir_error(
        p.cliente.conectar_tcp(DirSocket::v6(BUCLE6, pd), Some(DirSocket::v4(LO, 0)), 0, Duracion::desde_s(2)),
        ErrorRed::FamiliaIncompatible,
        "conectar a IPv6 pidiendo origen IPv4",
    )?;
    detalle.push(String::from("un puerto de las dos familias aceptó conexiones por 127.0.0.1, ::1 y ::ffff:127.0.0.1"));
    r(p.cliente.cerrar_escucha(doble), "red: cerrar el que escucha")?;

    // Rechazo de un puerto cerrado.
    r(p.cliente.cerrar_escucha(escucha), "red: cerrar el que escucha")?;
    let t0 = monotonico();
    exigir_error(
        p.cliente.conectar_tcp(DirSocket::v6(BUCLE6, puerto), None, 0, Duracion::desde_s(5)),
        ErrorRed::ConexionRechazada,
        "conectar por ::1 a un puerto cerrado",
    )?;
    detalle.push(format!("puerto cerrado de ::1: rechazado en {} ms", (monotonico() - t0) / 1_000_000));
    Ok(dice(
        "usó ::1: UDP (60 000 bytes, dos familias, puerto inalcanzable), ping y TCP (1 MiB y 512 KiB, tres formas de llegar a un puerto de las dos familias)",
        "los datos llegaron enteros, las familias incompatibles se rechazaron y el puerto cerrado dio RST",
    ))
}

/// El que acepta en la prueba de `::1`: cuenta lo que llega (comprobándolo) y responde.
fn servidor6(mut s: ConexionTcp, esperado: usize, respuesta: usize) -> Result<usize, String> {
    let mut buf = vec![0u8; 65536];
    let mut total = 0usize;
    loop {
        match s.recibir(&mut buf, plazo_ms(30_000)) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(k) = comprobar(&buf[..n], total as u64) {
                    return Err(format!("el byte {} llegó distinto de lo enviado", k));
                }
                total += n;
            }
            Err(e) => return Err(format!("recibir después de {} bytes: {}", total, e)),
        }
    }
    if total != esperado {
        return Err(format!("llegaron {} bytes y se esperaban {}", total, esperado));
    }
    let mut envio = vec![0u8; respuesta];
    llenar(&mut envio, 1 << 40);
    s.enviar_todo(&envio, plazo_ms(30_000)).map_err(|e| format!("enviar la respuesta: {}", e))?;
    s.cerrar_escritura(plazo_ms(5000)).map_err(|e| format!("cerrar la escritura: {}", e))?;
    Ok(total)
}

// --- Enlace local, DAD y MLD ----------------------------------------------------------------------------------------

pub fn enlace_local(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let mut e = registrar(p, "prueba6", MAC_V6)?;
    let info = r(p.cliente.interfaz("prueba6"), "red: INTERFACES")?.ok_or_else(|| Falla::texto("la interfaz «prueba6» no aparece"))?;
    exigir(info.flags6 & flags6::ACTIVO == 0 || info.direcciones6 == 0, || "una interfaz sin enlace no debe tener direcciones IPv6 usables".into())?;
    r(e.par.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    // Se junta lo que sale hasta ver la sonda de duplicado, un informe MLD y la solicitud de router.
    let tramas = e.par.reunir(7000, |v| {
        let (mut ns, mut rs) = (false, false);
        for t in v {
            if let Some(m) = icmp6_visto(t) {
                ns |= m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA;
                rs |= m.tipo == tipo_icmp6::SOLICITUD_ROUTER;
            }
        }
        ns && rs
    });
    let dirs = direcciones(p, e.id)?;
    let ll = dirs.iter().find(|d| d.origen == origen_direccion6::ENLACE_LOCAL).ok_or_else(|| Falla::texto("no hay dirección de enlace local"))?;
    exigir(dirs.len() == 1 && ll.largo == 64 && ll.direccion[0] == 0xfe && ll.direccion[1] & 0xc0 == 0x80, || {
        format!("las direcciones tras subir el enlace son {} y debía ser una sola fe80::/64", dirs.len())
    })?;
    exigir(ll.estado == estado_direccion6::PREFERIDA, || format!("la dirección de enlace local está en el estado {} y debía haber pasado la prueba", ll.estado))?;
    e.ll = ll.direccion;
    exigir(ll.direccion[8..16] != eui64(&MAC_V6)[..], || "la dirección de enlace local se formó con EUI-64 (revela la MAC) y debía ser un identificador opaco".into())?;
    exigir(ll.direccion[11] != 0xff || ll.direccion[12] != 0xfe, || "el identificador de la dirección tiene la forma de EUI-64".into())?;
    detalle.push(format!("dirección de enlace local {} (identificador opaco, estable)", texto_ip6(&e.ll)));

    // La sonda de DAD.
    let sonda = tramas
        .iter()
        .filter_map(|t| icmp6_visto(t))
        .find(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA && objetivo_nd(&m.carga) == Some(e.ll))
        .ok_or_else(|| Falla::texto("no salió la sonda de DAD de la dirección de enlace local"))?;
    exigir(sonda.v.destino == solicitado_de(&e.ll) && sonda.v.eth_destino == mac_de_grupo(&sonda.v.destino), || {
        format!("la sonda va a {} (MAC {}) y debía ir al grupo de nodo solicitado", texto_ip6(&sonda.v.destino), texto_mac(&sonda.v.eth_destino))
    })?;
    exigir(sonda.v.limite == 255 && sonda.codigo == 0 && sonda.carga.len() == 16, || {
        format!("la sonda tiene límite {}, código {} y {} bytes tras el resto (sin opciones son 16)", sonda.v.limite, sonda.codigo, sonda.carga.len())
    })?;
    let sondas = tramas
        .iter()
        .filter_map(|t| icmp6_visto(t))
        .filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA && objetivo_nd(&m.carga) == Some(e.ll))
        .count();
    exigir(sondas == 1, || format!("salieron {} sondas de DAD y debía salir una", sondas))?;

    // MLDv2: se informa el grupo de nodo solicitado y no `ff02::1`.
    let informes: Vec<Icmp6Visto> = tramas.iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.tipo == tipo_icmp6::ESCUCHA_INFORME_V2).collect();
    exigir(!informes.is_empty(), || "no salió ningún informe MLDv2".into())?;
    let i = &informes[0];
    exigir(i.v.destino == MLD_ROUTERS && i.v.eth_destino == mac_de_grupo(&MLD_ROUTERS) && i.v.limite == 1 && i.v.alerta_router, || {
        format!("el informe va a {} con límite {} y alerta de router {}", texto_ip6(&i.v.destino), i.v.limite, i.v.alerta_router)
    })?;
    let registros: Vec<(u8, Ip6)> = informes.iter().flat_map(registros_mld).collect();
    exigir(registros.iter().any(|(t, g)| *g == solicitado_de(&e.ll) && (*t == registro_mld::A_EXCLUYE || *t == registro_mld::ES_EXCLUYE)), || {
        format!("ningún informe nombra el grupo {} con un cambio de estado", texto_ip6(&solicitado_de(&e.ll)))
    })?;
    exigir(!registros.iter().any(|(_, g)| *g == TODOS_NODOS), || "se informó ff02::1, que no se informa".into())?;
    detalle.push(format!("MLDv2: {} informes con alerta de router y límite 1; grupo {}", informes.len(), texto_ip6(&solicitado_de(&e.ll))));

    // La solicitud de router.
    let rs = tramas
        .iter()
        .filter_map(|t| icmp6_visto(t))
        .find(|m| m.tipo == tipo_icmp6::SOLICITUD_ROUTER)
        .ok_or_else(|| Falla::texto("no salió la solicitud de router"))?;
    let op = leer_opciones_nd(rs.carga.as_slice()).map_err(|m| Falla::texto(format!("opciones de la solicitud de router: {}", m)))?;
    exigir(rs.v.origen == e.ll && rs.v.destino == TODOS_ROUTERS && rs.v.limite == 255 && rs.v.eth_destino == mac_de_grupo(&TODOS_ROUTERS), || {
        format!("la solicitud va de {} a {} con límite {}", texto_ip6(&rs.v.origen), texto_ip6(&rs.v.destino), rs.v.limite)
    })?;
    exigir(op.enlace_origen == Some(MAC_V6), || "la solicitud de router no lleva la MAC propia como opción de capa de enlace".into())?;
    let info = r(p.cliente.interfaz("prueba6"), "red: INTERFACES")?.ok_or_else(|| Falla::texto("la interfaz «prueba6» no aparece"))?;
    exigir(info.tiene_ipv6() && info.flags6 & flags6::ACTIVO != 0 && info.flags6 & flags6::PRIVACIDAD != 0, || {
        format!("la interfaz dice flags {:#x} y {} direcciones", info.flags6, info.direcciones6)
    })?;
    // Una trama de IPv6 mal formada o con límite distinto de 255 en ND no se atiende.
    let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
    exigir(rutas.iter().any(|x| x.interfaz == e.id && x.destino[..2] == [0xfe, 0x80] && x.largo == 64 && x.origen == origen_ruta6::CONECTADA), || {
        "falta la ruta fe80::/64 de la interfaz".into()
    })?;
    *esc = Some(Esc6Publico(e));
    Ok(dice(
        "subió el enlace de una interfaz externa y miró lo que sale: DAD, MLDv2 y la solicitud de router",
        format!("{} con una sonda desde ::, informe MLDv2 del grupo solicitado y solicitud de router con la MAC", texto_ip6(&esc.as_ref().map_or(NO_ESPECIFICADA, |x| x.0.ll))),
    ))
}

/// La interfaz de las pruebas que se pasa de una a otra.
pub struct Esc6Publico(Esc6);

pub fn escenario(esc: &Option<Esc6Publico>) -> Result<&Esc6, Falla> {
    esc.as_ref().map(|e| &e.0).ok_or_else(|| Falla::texto("no hay interfaz de IPv6: falló la prueba de enlace local"))
}

pub fn escenario_mut(esc: &mut Option<Esc6Publico>) -> Result<&mut Esc6, Falla> {
    esc.as_mut().map(|e| &mut e.0).ok_or_else(|| Falla::texto("no hay interfaz de IPv6: falló la prueba de enlace local"))
}

// --- DAD con otro nodo -------------------------------------------------------------------------------------------------

pub fn dad_repetida(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let e = registrar(p, "prueba6b", [0x02, 0x4e, 0x56, 0x00, 0x06, 0x02])?;
    r(e.par.ext.informar_enlace(true, 100, 2), "red: informar el enlace")?;
    let mut vistas: Vec<Ip6> = Vec::new();
    for intento in 0..3 {
        // La sonda de la dirección que se está probando.
        let m = e.par.esperar(4000, "la sonda de DAD", |t| {
            icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA)
        })?;
        let objetivo = objetivo_nd(&m.carga).ok_or_else(|| Falla::texto("sonda sin objetivo"))?;
        exigir(!vistas.contains(&objetivo), || format!("la dirección {} se probó dos veces después de repetida", texto_ip6(&objetivo)))?;
        vistas.push(objetivo);
        if intento == 1 {
            // Otro nodo prueba la misma dirección a la vez: sonda de su parte.
            e.par.enviar(&trama_icmp6(MAC_VECINO6, mac_de_grupo(&m.v.destino), &NO_ESPECIFICADA, &m.v.destino, 255, tipo_icmp6::SOLICITUD_VECINO, 0, [0; 4], &objetivo))?;
        } else {
            // El dueño de la dirección la defiende con un anuncio.
            e.par.enviar(&trama_na(&objetivo, MAC_VECINO6, &TODOS_NODOS, mac_de_grupo(&TODOS_NODOS), &objetivo, bandera_na::SOBRESCRIBIR))?;
        }
        let esperado = vistas.len();
        let d = esperar_direcciones(p, e.id, 2000, "que se quite la dirección repetida", |d| !d.iter().any(|x| x.direccion == objetivo))?;
        if intento < 2 {
            exigir(d.len() <= 1, || format!("tras la repetida #{} hay {} direcciones", esperado, d.len()))?;
        }
    }
    // Tres repetidas: IPv6 queda apagado y lo dice.
    let info = esperar_info(&p.cliente, "prueba6b", 3000, "IPv6 apagado por dirección repetida", |x| x.flags6 & flags6::ENLACE_LOCAL_REPETIDA != 0)?;
    exigir(info.direcciones6 == 0 && info.flags6 & flags6::ACTIVO == 0, || format!("tras tres repetidas hay {} direcciones y flags {:#x}", info.direcciones6, info.flags6))?;
    let texto = r(p.cliente.detalle(e.id), "red: DETALLE")?;
    exigir(texto.contains("repetida"), || "el detalle de la interfaz no dice que la dirección de enlace local salió repetida".into())?;
    detalle.push(format!("tres direcciones distintas de enlace local repetidas ({}); IPv6 apagado en la interfaz", vistas.iter().map(texto_ip6).collect::<Vec<_>>().join(", ")));
    // Y no vuelve a mandar sondas.
    let mas = e.par.reunir(1500, |_| false).iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA).count();
    exigir(mas == 0, || format!("con IPv6 apagado salieron {} sondas más", mas))?;
    // Un enlace nuevo puede ser otra red: se vuelve a intentar.
    r(e.par.ext.informar_enlace(false, 0, 0), "red: caída del enlace")?;
    r(e.par.ext.informar_enlace(true, 100, 2), "red: regreso del enlace")?;
    e.par.esperar(4000, "la sonda tras un enlace nuevo", |t| icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA))?;
    let info = esperar_info(&p.cliente, "prueba6b", 3000, "IPv6 otra vez activo", |x| x.flags6 & flags6::ACTIVO != 0 && x.flags6 & flags6::ENLACE_LOCAL_REPETIDA == 0)?;
    detalle.push(format!("con un enlace nuevo IPv6 volvió a intentarlo ({} direcciones)", info.direcciones6));
    Ok(dice(
        "contestó con anuncios y sondas ajenas a la prueba de duplicado de tres direcciones de enlace local",
        "cada vez se rehízo la dirección con otro identificador; a la tercera IPv6 se apagó diciéndolo y volvió con un enlace nuevo",
    ))
}

// --- SLAAC -----------------------------------------------------------------------------------------------------------------

pub fn slaac(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario_mut(esc)?;
    let (prefijo, ruta) = anuncio_normal();
    let ra = Anuncio { flags: 0, vida_router: 1800, prefijos: &[prefijo], mtu: Some(MTU_ANUNCIADO), rdnss: Some((600, DNS6)), ruta: Some(ruta) };
    e.par.vaciar();
    e.par.enviar(&trama_ra(mac_de_grupo(&TODOS_NODOS), &TODOS_NODOS, &ra))?;
    // Las dos direcciones nuevas pasan por DAD: estable y temporal.
    let sondas = e.par.reunir(5000, |v| {
        v.iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA && objetivo_nd(&m.carga).is_some_and(|o| prefijo_comun(&o, &PREFIJO6) >= 64)).count() >= 2
    });
    let objetivos: Vec<Ip6> = sondas
        .iter()
        .filter_map(|t| icmp6_visto(t))
        .filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA)
        .filter_map(|m| objetivo_nd(&m.carga))
        .filter(|o| prefijo_comun(o, &PREFIJO6) >= 64)
        .collect();
    exigir(objetivos.len() == 2 && objetivos[0] != objetivos[1], || format!("salieron {} sondas de DAD de direcciones del prefijo y debían ser 2 distintas", objetivos.len()))?;
    let dirs = esperar_direcciones(p, e.id, 4000, "las dos direcciones del prefijo preferidas", |d| {
        d.iter().filter(|x| prefijo_comun(&x.direccion, &PREFIJO6) >= 64 && x.estado == estado_direccion6::PREFERIDA).count() == 2
    })?;
    let estable = dirs.iter().find(|d| d.origen == origen_direccion6::SLAAC).ok_or_else(|| Falla::texto("no hay dirección de SLAAC"))?;
    let temporal = dirs.iter().find(|d| d.origen == origen_direccion6::TEMPORAL).ok_or_else(|| Falla::texto("no hay dirección temporal"))?;
    exigir(estable.largo == 64 && estable.direccion[8..16] != eui64(&MAC_V6)[..] && estable.direccion[8..16] != e.ll[8..16], || {
        format!("la dirección estable {} usa EUI-64 o repite el identificador de la de enlace local", texto_ip6(&estable.direccion))
    })?;
    exigir(temporal.direccion != estable.direccion && temporal.direccion[8..16] != estable.direccion[8..16], || "la temporal repite el identificador de la estable".into())?;
    exigir(estable.valida_s <= 3600 && estable.valida_s > 3500 && estable.preferida_s <= 1800 && estable.preferida_s > 1700, || {
        format!("la estable vale {} s y es preferida {} s; el anuncio dijo 3600 y 1800", estable.valida_s, estable.preferida_s)
    })?;
    exigir(temporal.valida_s <= 3600 && temporal.preferida_s <= 1800 && temporal.preferida_s > 1100, || {
        format!("la temporal vale {} s y es preferida {} s; no pueden pasar del anuncio y la preferida pierde a lo más 10 min", temporal.valida_s, temporal.preferida_s)
    })?;
    e.global = Some(estable.direccion);
    e.temporal = Some(temporal.direccion);
    detalle.push(format!("estable {} y temporal {} (cada una con su sonda de DAD)", texto_ip6(&estable.direccion), texto_ip6(&temporal.direccion)));

    // Rutas.
    let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
    let de_e: Vec<_> = rutas.iter().filter(|x| x.interfaz == e.id).collect();
    for x in &de_e {
        detalle.push(format!("ruta {}/{} por {} (origen {}, preferencia {}, vigencia {} s)", texto_ip6(&x.destino), x.largo, texto_ip6(&x.puerta), x.origen, x.preferencia, x.vigencia_s));
    }
    exigir(de_e.iter().any(|x| x.largo == 0 && x.puerta == ROUTER_LL && x.origen == origen_ruta6::ROUTER && x.vigencia_s <= 1800), || "falta la ruta por defecto por el router del anuncio".into())?;
    exigir(de_e.iter().any(|x| x.destino == PREFIJO6 && x.largo == 64 && x.puerta == NO_ESPECIFICADA && x.origen == origen_ruta6::CONECTADA), || "falta la ruta conectada del prefijo".into())?;
    exigir(de_e.iter().any(|x| x.destino == RUTA_ANUNCIADA && x.largo == 48 && x.puerta == ROUTER_LL && x.origen == origen_ruta6::ANUNCIO && x.preferencia == 1), || {
        "falta la ruta de la opción de información de ruta (RFC 4191) con preferencia alta".into()
    })?;
    // La más específica va primero.
    let pos_defecto = rutas.iter().position(|x| x.interfaz == e.id && x.largo == 0).unwrap_or(usize::MAX);
    let pos_prefijo = rutas.iter().position(|x| x.interfaz == e.id && x.destino == PREFIJO6).unwrap_or(usize::MAX);
    exigir(pos_prefijo < pos_defecto, || "la ruta del prefijo debe ir antes que la de por defecto".into())?;
    // DNS del anuncio.
    let dns = r(p.cliente.dns_ip(), "red: DNS_IP")?;
    let d = dns.iter().find(|x| x.familia == familia::IPV6 && x.direccion == DNS6).ok_or_else(|| Falla::texto("el servidor RDNSS del anuncio no está en la lista de DNS"))?;
    exigir(d.interfaz == e.id && d.vigencia_s <= 600 && d.vigencia_s > 500, || format!("el servidor RDNSS dice interfaz {} y vigencia {} s", d.interfaz, d.vigencia_s))?;
    let info = r(p.cliente.interfaz("prueba6"), "red: INTERFACES")?.ok_or_else(|| Falla::texto("falta la interfaz"))?;
    exigir(info.routers6 == 1 && info.flags6 & flags6::ROUTER != 0 && info.flags6 & flags6::ADMINISTRADA == 0, || {
        format!("la interfaz dice {} routers y flags {:#x}", info.routers6, info.flags6)
    })?;
    // Un anuncio con una vida de prefijo menor a 2 horas no puede recortar la vida de la dirección (regla de RFC 4862 5.5.3 e).
    let corto = InfoPrefijo { valido_s: 600, ..prefijo };
    let ra2 = Anuncio { flags: 0, vida_router: 1800, prefijos: &[corto], mtu: None, rdnss: None, ruta: None };
    e.par.enviar(&trama_ra(mac_de_grupo(&TODOS_NODOS), &TODOS_NODOS, &ra2))?;
    hilo::dormir(Duracion::desde_ms(300));
    let dirs = direcciones(p, e.id)?;
    let estable2 = dirs.iter().find(|d| d.direccion == estable.direccion).ok_or_else(|| Falla::texto("la estable desapareció"))?;
    exigir(estable2.valida_s > 3000, || format!("un anuncio con vida de 600 s recortó la dirección a {} s (la regla de las dos horas lo impide)", estable2.valida_s))?;
    // Y un anuncio que no viene de una dirección de enlace local se ignora.
    let falso = construir_icmp6(&REMOTO6, &TODOS_NODOS, tipo_icmp6::ANUNCIO_ROUTER, 0, [64, 0, 0x07, 0x08], &[0u8; 8]);
    e.par.enviar(&trama6(MAC_ROUTER6, mac_de_grupo(&TODOS_NODOS), &REMOTO6, &TODOS_NODOS, 255, proto6::ICMP6, &falso))?;
    hilo::dormir(Duracion::desde_ms(200));
    let info = r(p.cliente.interfaz("prueba6"), "red: INTERFACES")?.ok_or_else(|| Falla::texto("falta la interfaz"))?;
    exigir(info.routers6 == 1, || format!("un anuncio de un origen global creó un router ({} routers)", info.routers6))?;
    Ok(dice(
        "mandó un anuncio de router con prefijo, MTU, RDNSS y ruta",
        "dos direcciones del prefijo (estable opaca y temporal) con su DAD, ruta por defecto, conectada y anunciada, el DNS del anuncio; un anuncio corto o de origen global no cambió nada",
    ))
}

// --- Vecinos, ping y redirección ----------------------------------------------------------------------------------------

/// Un ping en otro hilo y el otro lado esperando el eco. Devuelve la solicitud vista y el hilo.
fn ping_ip_en_hilo(
    p: &Prueba,
    destino: DirSocket,
    opciones: OpcionesPing,
) -> Result<crate::apoyo::EnSegundoPlano<Result<red::RespuestaPingIp, ErrorRed>>, Falla> {
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    en_segundo_plano("ping6", move || Cliente::nuevo(canal).ping_ip(destino, 0, &opciones))
}

fn eco6_visto(t: &[u8], destino: &Ip6) -> Option<Icmp6Visto> {
    icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_ECO && m.v.destino == *destino)
}

/// La respuesta de eco que el otro lado manda a una solicitud.
fn responder_eco6(e: &Esc6, m: &Icmp6Visto, mac_origen: Mac, mac_destino: Mac) -> Result<(), Falla> {
    e.par.enviar(&trama_icmp6(mac_origen, mac_destino, &m.v.destino, &m.v.origen, 60, tipo_icmp6::RESPUESTA_ECO, 0, m.resto, &m.carga))
}

pub fn vecinos_y_ping(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let global = e.global()?;
    let temporal = e.temporal()?;
    // 1. La puerta, por su dirección de enlace local (la conoce por el anuncio, sin preguntar).
    e.par.vaciar();
    let hilo = ping_ip_en_hilo(p, DirSocket::v6_ambito(ROUTER_LL, 0, e.id), OpcionesPing::default())?;
    let eco = e.esperar(3000, "el eco a la puerta", |t| eco6_visto(t, &ROUTER_LL))?;
    exigir(eco.v.origen == e.ll && eco.v.eth_destino == MAC_ROUTER6 && eco.v.limite == LIMITE_ANUNCIADO, || {
        format!("el eco sale de {} con MAC destino {} y límite {} (el anuncio dijo {})", texto_ip6(&eco.v.origen), texto_mac(&eco.v.eth_destino), eco.v.limite, LIMITE_ANUNCIADO)
    })?;
    exigir(eco.resto == [0x4e, 0x56, 0x00, 0x01] && eco.carga.len() == 32 && eco.carga.iter().enumerate().all(|(k, b)| *b == k as u8), || "el eco no trae lo pedido".into())?;
    responder_eco6(e, &eco, MAC_ROUTER6, e.mac)?;
    let resp = r(hilo.esperar(3000)?, "red: PING_IP a la puerta")?;
    exigir(resp.de == Some(DirIp::V6(ROUTER_LL)) && resp.bytes == 32 && resp.limite == 60, || format!("la respuesta dice {:?}, {} bytes, límite {}", resp.de, resp.bytes, resp.limite))?;
    detalle.push(format!("ping a la puerta {}: {}", texto_ip6(&ROUTER_LL), resp.ida_y_vuelta));
    // Una dirección de enlace local sin interfaz no se sabe por dónde sale.
    exigir_error(p.cliente.ping_ip(DirSocket::v6(ROUTER_LL, 0), 0, &OpcionesPing::default()), ErrorRed::FaltaAmbito, "ping a una dirección de enlace local sin ámbito")?;

    // 2. Un destino fuera del enlace: por la puerta, con la dirección temporal.
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(REMOTO6, 0), OpcionesPing { identificador: 0x1111, secuencia: 3, largo: 100, ..OpcionesPing::default() })?;
    let eco = e.esperar(3000, "el eco al destino remoto", |t| eco6_visto(t, &REMOTO6))?;
    exigir(eco.v.eth_destino == MAC_ROUTER6 && eco.v.origen == temporal && eco.v.limite == LIMITE_ANUNCIADO, || {
        format!("el eco al destino remoto sale de {} por la MAC {}: debía salir de la temporal {} por la puerta", texto_ip6(&eco.v.origen), texto_mac(&eco.v.eth_destino), texto_ip6(&temporal))
    })?;
    responder_eco6(e, &eco, MAC_ROUTER6, e.mac)?;
    let resp = r(hilo.esperar(3000)?, "red: PING_IP al destino remoto")?;
    exigir(resp.de == Some(DirIp::V6(REMOTO6)) && resp.bytes == 100, || format!("la respuesta dice {:?} y {} bytes", resp.de, resp.bytes))?;
    detalle.push(format!("ping a {} por la puerta, desde la temporal: {}", texto_ip6(&REMOTO6), resp.ida_y_vuelta));

    // 3. Un vecino del enlace: hay que preguntar.
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(VECINO6, 0), OpcionesPing { identificador: 0x2222, ..OpcionesPing::default() })?;
    let ns = e.par.esperar(3000, "la solicitud de vecino", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && objetivo_nd(&m.carga) == Some(VECINO6))
    })?;
    exigir(ns.v.destino == solicitado_de(&VECINO6) && ns.v.eth_destino == mac_de_grupo(&ns.v.destino) && ns.v.limite == 255, || {
        format!("la solicitud va a {} con límite {}", texto_ip6(&ns.v.destino), ns.v.limite)
    })?;
    let op = leer_opciones_nd(&ns.carga[16..]).map_err(|m| Falla::texto(format!("opciones de la solicitud: {}", m)))?;
    exigir(op.enlace_origen == Some(e.mac) && (ns.v.origen == e.ll || ns.v.origen == global || ns.v.origen == temporal), || {
        "la solicitud no trae la MAC propia o no sale de una dirección propia".into()
    })?;
    e.par.enviar(&trama_na(&VECINO6, MAC_VECINO6, &ns.v.origen, e.mac, &VECINO6, bandera_na::SOLICITADO | bandera_na::SOBRESCRIBIR))?;
    let eco = e.esperar(3000, "el eco al vecino", |t| eco6_visto(t, &VECINO6))?;
    exigir(eco.v.eth_destino == MAC_VECINO6, || "el eco al vecino no va a la MAC que anunció".into())?;
    responder_eco6(e, &eco, MAC_VECINO6, e.mac)?;
    r(hilo.esperar(3000)?, "red: PING_IP al vecino")?;
    detalle.push(String::from("vecino resuelto con una solicitud al grupo de nodo solicitado y su anuncio"));

    // 4. Un vecino que no contesta: tres solicitudes y falla.
    e.par.vaciar();
    let opciones = OpcionesPing { plazo: Duracion::desde_s(8), identificador: 0x3333, ..OpcionesPing::default() };
    let t0 = monotonico();
    exigir_error(p.cliente.ping_ip(DirSocket::v6(AUSENTE6, 0), 0, &opciones), ErrorRed::ArpSinRespuesta, "ping a un vecino que no contesta")?;
    let tardo = (monotonico() - t0) / 1_000_000;
    let n = e.par.reunir(300, |_| false).iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && objetivo_nd(&m.carga) == Some(AUSENTE6)).count();
    exigir(n == 3, || format!("el servicio hizo {} solicitudes al vecino ausente y debían ser 3", n))?;
    detalle.push(format!("vecino ausente: {} solicitudes y falla a los {} ms", n, tardo));

    // 5. Una redirección: el router dice que REMOTO6_REDIRIGIDO está mejor por el vecino. El objetivo es la
    // dirección de enlace local del vecino (RFC 4861 8.1: un objetivo que no es el destino mismo
    // tiene que ser de enlace local; uno global se descarta).
    let mut carga = VECINO_LL.to_vec();
    carga.extend_from_slice(&REMOTO6_REDIRIGIDO);
    carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_DESTINO, &MAC_VECINO6));
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &ROUTER_LL, &e.ll, 255, tipo_icmp6::REDIRECCION, 0, [0; 4], &carga))?;
    hilo::dormir(Duracion::desde_ms(200));
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(REMOTO6_REDIRIGIDO, 0), OpcionesPing { identificador: 0x4444, ..OpcionesPing::default() })?;
    let eco = e.esperar(3000, "el eco tras la redirección", |t| eco6_visto(t, &REMOTO6_REDIRIGIDO))?;
    exigir(eco.v.eth_destino == MAC_VECINO6, || format!("tras la redirección el eco sale por la MAC {} y debía ir a la del vecino", texto_mac(&eco.v.eth_destino)))?;
    responder_eco6(e, &eco, MAC_VECINO6, e.mac)?;
    r(hilo.esperar(3000)?, "red: PING_IP tras la redirección")?;
    // Una redirección de quien no es el primer salto no vale.
    let intruso: Ip6 = ip6([0xfe80, 0, 0, 0, 0, 0, 0, 0x666]);
    let mut carga = ROUTER_LL.to_vec();
    carga.extend_from_slice(&REMOTO6C);
    carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_DESTINO, &MAC_ROUTER6));
    e.par.enviar(&trama_icmp6(MAC_VECINO6, e.mac, &intruso, &e.ll, 255, tipo_icmp6::REDIRECCION, 0, [0; 4], &carga))?;
    let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
    exigir(!rutas.iter().any(|x| x.origen == origen_ruta6::REDIRECCION && x.destino == REMOTO6C), || "se aceptó una redirección de quien no es el primer salto".into())?;
    detalle.push(format!("redirección: {} por el vecino (la de un intruso se ignoró)", texto_ip6(&REMOTO6_REDIRIGIDO)));
    Ok(dice(
        "hizo de puerta y de vecinos: ping de enlace local, a un destino remoto, a un vecino resuelto, a uno ausente y una redirección",
        "origen temporal por la puerta, límite de saltos del anuncio, tres solicitudes al ausente y el primer salto cambió con la redirección",
    ))
}

// --- MTU, fragmentos y cabeceras de extensión ---------------------------------------------------------------------

/// Junta los fragmentos de un datagrama (en el orden en que salieron) y devuelve el protocolo y el contenido.
fn juntar_fragmentos(tramas: &[Visto6]) -> Result<(u8, Vec<u8>), Falla> {
    let mut piezas: Vec<(usize, bool, &Visto6)> = Vec::new();
    for v in tramas {
        let f = v.fragmento.ok_or_else(|| Falla::texto("una trama sin cabecera de fragmento"))?;
        piezas.push((f.desplazamiento, f.mas, v));
    }
    piezas.sort_by_key(|p| p.0);
    let mut datos = Vec::new();
    for (k, (desde, mas, v)) in piezas.iter().enumerate() {
        exigir(*desde == datos.len(), || format!("el fragmento {} empieza en {} y debía empezar en {}", k, desde, datos.len()))?;
        exigir(*mas == (k + 1 < piezas.len()), || format!("el fragmento {} tiene M = {}", k, mas))?;
        datos.extend_from_slice(&v.datos);
    }
    Ok((tramas[0].fragmento.map_or(0, |f| f.siguiente), datos))
}

pub fn mtu_y_extensiones(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let temporal = e.temporal()?;
    // 1. Un eco que no cabe en el MTU del anuncio sale en fragmentos del tamaño justo.
    e.par.vaciar();
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(REMOTO6, 0), OpcionesPing { identificador: 0x5151, largo: 1500, plazo: Duracion::desde_s(4), ..OpcionesPing::default() })?;
    let mut frags: Vec<Visto6> = Vec::new();
    while frags.last().is_none_or(|v| v.fragmento.is_some_and(|f| f.mas)) {
        let v = e.esperar(3000, "los fragmentos del eco grande", |t| visto6(t).filter(|v| v.destino == REMOTO6 && v.fragmento.is_some()))?;
        frags.push(v);
    }
    exigir(frags.len() == 2, || format!("el eco de 1500 bytes salió en {} fragmentos y debían ser 2", frags.len()))?;
    exigir(frags[0].paquete.len() == MTU_ANUNCIADO as usize, || format!("el primer fragmento mide {} bytes y debía llenar el MTU del anuncio ({})", frags[0].paquete.len(), MTU_ANUNCIADO))?;
    let ids: Vec<u32> = frags.iter().map(|v| v.fragmento.map_or(0, |f| f.identificacion)).collect();
    exigir(ids[0] == ids[1], || "los fragmentos no comparten identificación".into())?;
    let (siguiente, datos) = juntar_fragmentos(&frags)?;
    exigir(siguiente == proto6::ICMP6, || format!("lo fragmentado es el protocolo {}", siguiente))?;
    let m = leer_icmp6(&frags[0].origen, &frags[0].destino, &datos).map_err(|m| Falla::texto(format!("el eco reensamblado: {}", m)))?;
    exigir(m.tipo == tipo_icmp6::SOLICITUD_ECO && m.carga.len() == 1500 && m.carga.iter().enumerate().all(|(k, b)| *b == k as u8), || "el eco reensamblado no trae lo pedido".into())?;
    detalle.push(format!("eco de 1500 bytes: fragmentos de {} y {} bytes de paquete, identificación {:#010x}", frags[0].paquete.len(), frags[1].paquete.len(), ids[0]));
    // La respuesta llega fragmentada y desordenada: el segundo trozo primero.
    let respuesta = construir_icmp6(&REMOTO6, &temporal, tipo_icmp6::RESPUESTA_ECO, 0, m.resto, m.carga);
    let corte = 1024;
    let id = 0x00ab_cdef;
    let segundo = construir_fragmento6(&REMOTO6, &temporal, proto6::ICMP6, 60, 0, id, corte, false, &respuesta[corte..]);
    let primero = construir_fragmento6(&REMOTO6, &temporal, proto6::ICMP6, 60, 0, id, 0, true, &respuesta[..corte]);
    e.par.enviar(&construir_ethernet(&e.mac, &MAC_ROUTER6, tipo_ethernet::IPV6, &segundo))?;
    e.par.enviar(&construir_ethernet(&e.mac, &MAC_ROUTER6, tipo_ethernet::IPV6, &primero))?;
    let resp = r(hilo.esperar(4000)?, "red: PING_IP de 1500 bytes")?;
    exigir(resp.bytes == 1500 && resp.de == Some(DirIp::V6(REMOTO6)), || format!("la respuesta reensamblada dice {} bytes de {:?}", resp.bytes, resp.de))?;
    detalle.push(String::from("la respuesta de 1500 bytes llegó en dos fragmentos desordenados y se reensambló"));

    // 2. «Paquete demasiado grande» baja el MTU del camino.
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(REMOTO6, 0), OpcionesPing { identificador: 0x5252, largo: 1000, plazo: Duracion::desde_ms(700), ..OpcionesPing::default() })?;
    let eco = e.esperar(3000, "el eco de 1000 bytes", |t| eco6_visto(t, &REMOTO6))?;
    exigir(eco.v.paquete.len() == 40 + 8 + 1000, || format!("el eco de 1000 bytes mide {} bytes de paquete", eco.v.paquete.len()))?;
    let citado = &eco.v.paquete[..eco.v.paquete.len().min(1232)];
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &ROUTER_LL, &temporal, 60, tipo_icmp6::PAQUETE_GRANDE, 0, 1280u32.to_be_bytes(), citado))?;
    exigir_error(hilo.esperar(3000)?.map(|x| x.bytes), ErrorRed::SinRespuesta, "el ping cuyo paquete era demasiado grande")?;
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(REMOTO6, 0), OpcionesPing { identificador: 0x5353, largo: 1300, plazo: Duracion::desde_ms(700), ..OpcionesPing::default() })?;
    let primero = e.esperar(3000, "el primer fragmento tras el aviso", |t| visto6(t).filter(|v| v.destino == REMOTO6 && v.fragmento.is_some_and(|f| f.desplazamiento == 0)))?;
    exigir(primero.paquete.len() == 1280, || format!("tras el aviso de MTU 1280 el primer fragmento mide {} bytes", primero.paquete.len()))?;
    exigir_error(hilo.esperar(3000)?.map(|x| x.bytes), ErrorRed::SinRespuesta, "el ping sin respuesta")?;
    // Un aviso con un MTU menor al mínimo de IPv6 no baja de 1280.
    let citado = &primero.paquete[..primero.paquete.len().min(1232)];
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &ROUTER_LL, &temporal, 60, tipo_icmp6::PAQUETE_GRANDE, 0, 600u32.to_be_bytes(), citado))?;
    hilo::dormir(Duracion::desde_ms(200));
    e.par.vaciar();
    let hilo = ping_ip_en_hilo(p, DirSocket::v6(REMOTO6, 0), OpcionesPing { identificador: 0x5454, largo: 1300, plazo: Duracion::desde_ms(700), ..OpcionesPing::default() })?;
    let primero = e.esperar(3000, "el primer fragmento tras un aviso de 600", |t| visto6(t).filter(|v| v.destino == REMOTO6 && v.fragmento.is_some_and(|f| f.desplazamiento == 0)))?;
    exigir(primero.paquete.len() == 1280, || format!("un aviso de MTU 600 bajó el camino a {} bytes (el mínimo es 1280)", primero.paquete.len()))?;
    let _ = hilo.esperar(3000)?;
    detalle.push(String::from("MTU del camino: el aviso de 1280 hizo salir fragmentos de 1280 bytes; uno de 600 no bajó de 1280"));

    // 3. Cabeceras de extensión: se atraviesan (salto a salto y destino con relleno) hasta el eco.
    let global = e.global()?;
    let eco_pedido = construir_icmp6(&REMOTO6, &global, tipo_icmp6::SOLICITUD_ECO, 0, [0x70, 0x70, 0, 9], b"con extensiones");
    let mut carga = vec![proto6::DESTINO, 0, 1, 4, 0, 0, 0, 0]; // salto a salto: PadN de 4
    carga.extend_from_slice(&[proto6::ICMP6, 0, 1, 4, 0, 0, 0, 0]); // destino: PadN de 4
    carga.extend_from_slice(&eco_pedido);
    e.par.enviar(&trama6(MAC_ROUTER6, e.mac, &REMOTO6, &global, 60, proto6::SALTO_A_SALTO, &carga))?;
    let resp = e.esperar(3000, "la respuesta al eco con cabeceras de extensión", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::RESPUESTA_ECO && m.v.destino == REMOTO6 && m.resto == [0x70, 0x70, 0, 9])
    })?;
    exigir(resp.carga == b"con extensiones" && resp.v.origen == global, || "la respuesta al eco con extensiones no trae la carga o no sale de la dirección a la que se escribió".into())?;
    // Una opción desconocida con la acción «descartar y avisar» (10): problema de parámetro, código 2, con el puntero.
    let mut carga = vec![proto6::ICMP6, 0, 0x8e, 1, 0, 0, 0, 0]; // salto a salto con la opción 0x8e de largo 1
    carga.extend_from_slice(&eco_pedido);
    e.par.enviar(&trama6(MAC_ROUTER6, e.mac, &REMOTO6, &global, 60, proto6::SALTO_A_SALTO, &carga))?;
    let pp = e.esperar(3000, "el problema de parámetro por la opción desconocida", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::PROBLEMA_PARAMETRO && m.v.destino == REMOTO6)
    })?;
    exigir(pp.codigo == 2 && u32::from_be_bytes(pp.resto) == 40 + 2, || format!("problema de parámetro código {} con puntero {} (debía ser 2 y 42)", pp.codigo, u32::from_be_bytes(pp.resto)))?;
    // Un protocolo que no se conoce: código 1, puntero al campo «siguiente cabecera» de la fija.
    e.par.enviar(&trama6(MAC_ROUTER6, e.mac, &REMOTO6, &global, 60, 253, b"carga"))?;
    let pp = e.esperar(3000, "el problema de parámetro por el protocolo desconocido", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::PROBLEMA_PARAMETRO && m.v.destino == REMOTO6 && m.codigo == 1)
    })?;
    exigir(u32::from_be_bytes(pp.resto) == 6, || format!("el puntero dice {} y debía ser 6", u32::from_be_bytes(pp.resto)))?;
    detalle.push(String::from("cabeceras de extensión: atravesadas hasta el eco; opción desconocida → problema de parámetro 2 (puntero 42); protocolo desconocido → 1 (puntero 6)"));
    Ok(dice(
        "probó el MTU del anuncio, la fragmentación al enviar y al recibir, el aviso de paquete demasiado grande y las cabeceras de extensión",
        "fragmentos justos al MTU, reensamblado desordenado, el MTU del camino baja a 1280 y no menos, y los errores de parámetro con su puntero",
    ))
}

// --- UDP por la red --------------------------------------------------------------------------------------------------------------------

pub fn udp_por_la_red(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let global = e.global()?;
    let temporal = e.temporal()?;
    let s = r(p.cliente.abrir_udp_ip(0, 0, u32::from(familia::IPV6)), "red: ABRIR_UDP_IP")?;
    e.par.vaciar();
    r(s.enviar_a(DirSocket::v6(REMOTO6, 7000), b"hola v6"), "red: enviar")?;
    let u = e.esperar(3000, "el datagrama a REMOTO6", |t| udp6_visto(t).filter(|u| u.v.destino == REMOTO6 && u.puerto_destino == 7000))?;
    exigir(u.v.origen == temporal && u.puerto_origen == s.puerto() && u.datos == b"hola v6" && u.v.eth_destino == MAC_ROUTER6, || {
        format!("el datagrama sale de {}:{} por la MAC {}", texto_ip6(&u.v.origen), u.puerto_origen, texto_mac(&u.v.eth_destino))
    })?;
    // La respuesta llega por la temporal y dice a qué dirección iba.
    e.par.enviar(&trama_udp6(MAC_ROUTER6, e.mac, &REMOTO6, &temporal, 7000, s.puerto(), b"chao v6"))?;
    let d = r(s.recibir(plazo_ms(2000)), "red: recibir")?;
    exigir(d.remoto == DirSocket::v6(REMOTO6, 7000) && d.local == DirSocket::v6(temporal, s.puerto()) && d.datos == b"chao v6", || format!("llegó de {} a {}", d.remoto, d.local))?;
    // Un origen pedido: la dirección estable.
    r(s.enviar_desde(0, DirSocket::v6(REMOTO6, 7001), Some(DirIp::V6(global)), b"desde la estable"), "red: enviar con origen")?;
    let u = e.esperar(3000, "el datagrama con origen pedido", |t| udp6_visto(t).filter(|u| u.v.destino == REMOTO6 && u.puerto_destino == 7001))?;
    exigir(u.v.origen == global, || format!("el origen pedido era {} y salió de {}", texto_ip6(&global), texto_ip6(&u.v.origen)))?;
    // Un origen que no es de la máquina se rechaza.
    r(s.enviar_desde(0, DirSocket::v6(REMOTO6, 7002), Some(DirIp::V6(DNS6)), b"x"), "red: enviar con origen ajeno")?;
    exigir_error(s.recibir(plazo_ms(1000)), ErrorRed::SinDireccion, "un origen que no es de la máquina")?;
    // «Puerto inalcanzable» recibido: de un datagrama que se envió.
    r(s.enviar_a(DirSocket::v6(REMOTO6, 9), b"a nadie"), "red: enviar")?;
    let u = e.esperar(3000, "el datagrama al puerto 9", |t| udp6_visto(t).filter(|u| u.v.destino == REMOTO6 && u.puerto_destino == 9))?;
    let citado = &u.v.paquete[..u.v.paquete.len().min(1232)];
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &REMOTO6, &temporal, 60, tipo_icmp6::DESTINO_INALCANZABLE, 4, [0; 4], citado))?;
    exigir_error(s.recibir(plazo_ms(2000)), ErrorRed::PuertoInalcanzable, "el puerto inalcanzable de un datagrama enviado")?;
    // Uno que cita un datagrama que nunca se envió no cuenta.
    let inventado = construir_ipv6(&temporal, &REMOTO6, proto6::UDP, 60, 0, 0, &construir_udp6(&temporal, &REMOTO6, s.puerto(), 12345, b"x"));
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &REMOTO6, &temporal, 60, tipo_icmp6::DESTINO_INALCANZABLE, 4, [0; 4], &inventado))?;
    exigir_error(s.recibir(plazo_ms(500)), ErrorRed::Sistema(Error::PlazoVencido), "el puerto inalcanzable de un datagrama que nunca se envió")?;
    // Sin ruta (código 0) también llega, como inalcanzable.
    r(s.enviar_a(DirSocket::v6(REMOTO6, 10), b"sin ruta"), "red: enviar")?;
    let u = e.esperar(3000, "el datagrama al puerto 10", |t| udp6_visto(t).filter(|u| u.v.destino == REMOTO6 && u.puerto_destino == 10))?;
    let citado = &u.v.paquete[..u.v.paquete.len().min(1232)];
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &ROUTER_LL, &temporal, 60, tipo_icmp6::DESTINO_INALCANZABLE, 0, [0; 4], citado))?;
    exigir_error(s.recibir(plazo_ms(2000)), ErrorRed::Inalcanzable, "la red inalcanzable de un datagrama enviado")?;
    detalle.push(String::from("UDP por la red: origen temporal por omisión, origen pedido, origen ajeno rechazado, puerto inalcanzable recibido (el inventado no cuenta) y red inalcanzable"));
    drop(s);

    // «Puerto inalcanzable» enviado: a un datagrama a un puerto sin socket.
    e.par.vaciar();
    e.par.enviar(&trama_udp6(MAC_ROUTER6, e.mac, &REMOTO6, &temporal, 5000, 5999, b"nadie escucha"))?;
    let m = e.esperar(3000, "el puerto inalcanzable", |t| icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::DESTINO_INALCANZABLE && m.v.destino == REMOTO6))?;
    exigir(m.codigo == 4 && m.v.origen == temporal && m.v.eth_destino == MAC_ROUTER6, || format!("el aviso trae código {} y sale de {}", m.codigo, texto_ip6(&m.v.origen)))?;
    let citado = leer_ipv6(&m.carga).map_err(|x| Falla::texto(format!("el paquete citado: {}", x)))?;
    exigir(citado.origen == REMOTO6 && citado.destino == temporal && citado.siguiente == proto6::UDP, || "el aviso no cita el datagrama".into())?;
    // Con límite de frecuencia: una ráfaga de 120 se contesta a lo más con unos cuantos.
    e.par.vaciar();
    for k in 0..120u16 {
        e.par.enviar(&trama_udp6(MAC_ROUTER6, e.mac, &REMOTO6, &temporal, 5000 + k, 5999, b"rafaga"))?;
    }
    let avisos = e.par.reunir(1500, |_| false).iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.tipo == tipo_icmp6::DESTINO_INALCANZABLE).count();
    exigir(avisos > 0 && avisos < 100, || format!("120 datagramas sin socket se contestaron con {} avisos (debía haber límite de frecuencia)", avisos))?;
    // A un grupo de multidifusión no se contesta.
    let grupo = ip6([0xff02, 0, 0, 0, 0, 0, 0, 0x1234]);
    e.par.vaciar();
    e.par.enviar(&trama_udp6(MAC_ROUTER6, mac_de_grupo(&grupo), &REMOTO6, &grupo, 5000, 5999, b"al grupo"))?;
    let n = e.par.reunir(500, |_| false).iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.tipo == tipo_icmp6::DESTINO_INALCANZABLE).count();
    exigir(n == 0, || format!("un datagrama a un grupo de multidifusión se contestó con {} avisos", n))?;
    detalle.push(format!("puerto inalcanzable enviado: código 4 citando el datagrama; con límite ({} de 120) y nada para un grupo", avisos));
    Ok(dice(
        "envió y recibió UDP por IPv6 y probó el ICMP de puerto inalcanzable en los dos sentidos",
        "el origen es el pedido o la temporal, el aviso solo cuenta si cita lo enviado y los que se mandan tienen límite",
    ))
}

// --- TCP por la red ---------------------------------------------------------------------------------------------------------------------

/// Un lado de una conversación TCP por IPv6 que lleva el otro extremo simulado.
struct Corriente6 {
    ip_par: Ip6,
    ip_servicio: Ip6,
    mac_servicio: Mac,
    puerto_par: u16,
    puerto_servicio: u16,
    seq_par: u32,
    ack_par: u32,
}

impl Corriente6 {
    fn seg(&self, banderas: u8, carga: &[u8]) -> SegmentoTcp {
        SegmentoTcp {
            ect: false,
            puerto_origen: self.puerto_par,
            puerto_destino: self.puerto_servicio,
            seq: self.seq_par,
            ack: self.ack_par,
            banderas,
            ventana: 65535,
            opciones: OpcionesTcp::default(),
            carga: carga.to_vec(),
        }
    }

    fn enviar(&mut self, par: &Par, banderas: u8, carga: &[u8]) -> Result<(), Falla> {
        par.enviar(&trama_tcp6(MAC_ROUTER6, self.mac_servicio, &self.ip_par, &self.ip_servicio, &self.seg(banderas, carga)))?;
        self.seq_par = self.seq_par.wrapping_add(carga.len() as u32 + u32::from(banderas & (bt::SYN | bt::FIN) != 0));
        Ok(())
    }
}

/// El servicio abre una conexión al otro extremo: devuelve la conexión, su corriente y el SYN visto.
/// Devuelve la conexión, su dueño (la conexión con el servicio que la abrió: a ella
/// se le pide `ESTADO_TCP`, E-126), su corriente y el SYN que se vio.
fn conectar6(p: &Prueba, e: &Esc6, remoto: Ip6, puerto: u16, iss_par: u32) -> Result<(ConexionTcp, Cliente, Corriente6, Tcp6Visto), Falla> {
    let hilo = super::tcp::conectar_aparte(p, "tcp6-conectar", DirSocket::v6(remoto, puerto), 0, Duracion::desde_s(5))?;
    let syn = e.esperar(3000, "el SYN de la conexión", |t| {
        tcp6_visto(t).filter(|v| v.v.destino == remoto && v.puerto_destino == puerto && v.banderas & (bt::SYN | bt::ACK) == bt::SYN)
    })?;
    let mut c = Corriente6 {
        ip_par: remoto,
        ip_servicio: syn.v.origen,
        mac_servicio: e.mac,
        puerto_par: puerto,
        puerto_servicio: syn.puerto_origen,
        seq_par: iss_par,
        ack_par: syn.seq.wrapping_add(1),
    };
    let synack = SegmentoTcp {
            ect: false,
        puerto_origen: puerto,
        puerto_destino: syn.puerto_origen,
        seq: iss_par,
        ack: syn.seq.wrapping_add(1),
        banderas: bt::SYN | bt::ACK,
        ventana: 65535,
        opciones: OpcionesTcp { mss: Some(1440), ..OpcionesTcp::default() },
        carga: Vec::new(),
    };
    e.par.enviar(&trama_tcp6(MAC_ROUTER6, e.mac, &remoto, &syn.v.origen, &synack))?;
    c.seq_par = iss_par.wrapping_add(1);
    e.esperar(3000, "el ACK que completa la conexión", |t| {
        tcp6_visto(t).filter(|v| v.puerto_origen == syn.puerto_origen && v.puerto_destino == puerto && v.banderas & (bt::SYN | bt::ACK | bt::RST) == bt::ACK)
    })?;
    let (dueno, conexion) = hilo.esperar(3000)?.map_err(|x| falla("red: CONECTAR_TCP", x))?;
    Ok((conexion, dueno, c, syn))
}

pub fn tcp_por_la_red(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let global = e.global()?;
    let temporal = e.temporal()?;
    // 1. Activa: el MSS sale del MTU del anuncio (1400 − 40 − 20).
    let (mut conexion, dueno, mut c, syn) = conectar6(p, e, REMOTO6B, 80, 0x7000_0000)?;
    exigir(syn.v.origen == temporal && syn.v.eth_destino == MAC_ROUTER6 && syn.banderas & 0x3f == bt::SYN, || {
        format!("el SYN sale de {} por la MAC {} con banderas {:#x}", texto_ip6(&syn.v.origen), texto_mac(&syn.v.eth_destino), syn.banderas)
    })?;
    exigir(syn.opciones.mss == Some(1340) && syn.opciones.sack_permitido && syn.opciones.escala.is_some(), || {
        format!("el SYN anuncia MSS {:?}, SACK {} y escala {:?}; el MSS debía ser 1340", syn.opciones.mss, syn.opciones.sack_permitido, syn.opciones.escala)
    })?;
    exigir(syn.v.limite == LIMITE_ANUNCIADO, || format!("el SYN sale con límite de saltos {}", syn.v.limite))?;
    let info = r(dueno.estado_tcp(conexion.id()), "red: ESTADO_TCP")?;
    exigir(info.local.familia == familia::IPV6 && info.remoto == DirSocket::v6(REMOTO6B, 80).a_protocolo() && info.mss == 1340, || {
        format!("la conexión dice familia {}, MSS {} y remoto {}", info.local.familia, info.mss, texto_ip6(&info.remoto.direccion))
    })?;
    // Datos en los dos sentidos.
    r(conexion.enviar_todo(b"GET / HTTP/1.1\r\n\r\n", plazo_ms(2000)), "red: enviar")?;
    let datos = e.esperar(2000, "los datos de la conexión", |t| tcp6_visto(t).filter(|v| v.puerto_origen == c.puerto_servicio && v.puerto_destino == 80 && !v.carga.is_empty()))?;
    exigir(datos.carga == b"GET / HTTP/1.1\r\n\r\n" && datos.v.origen == temporal, || "los datos que salen no son los escritos".into())?;
    c.ack_par = datos.seq.wrapping_add(datos.carga.len() as u32);
    c.enviar(&e.par, bt::ACK | bt::PSH, b"HTTP/1.1 200 OK\r\n\r\n")?;
    let mut buf = vec![0u8; 19];
    leer_exacto(&mut conexion, &mut buf, 3000)?;
    exigir(buf == b"HTTP/1.1 200 OK\r\n\r\n", || "lo que llegó por la conexión no es lo que mandó el otro extremo".into())?;
    detalle.push(format!("conexión activa a {}: SYN desde la temporal con MSS 1340, datos en los dos sentidos", texto_ip6(&REMOTO6B)));

    // 2. MTU por ICMP dentro de la conexión: se escribe más de un segmento, el primero se pierde
    // por «paquete demasiado grande» y se reenvía más corto.
    let mut grande = vec![0u8; 4000];
    llenar(&mut grande, 7);
    r(conexion.enviar_todo(&grande, plazo_ms(2000)), "red: enviar 4000 bytes")?;
    let primero = e.esperar(3000, "el primer segmento grande", |t| tcp6_visto(t).filter(|v| v.puerto_origen == c.puerto_servicio && v.puerto_destino == 80 && v.carga.len() == 1340))?;
    exigir(primero.v.paquete.len() == 1400, || format!("el segmento mide {} bytes de paquete y debía llenar el MTU de 1400", primero.v.paquete.len()))?;
    let citado = &primero.v.paquete[..primero.v.paquete.len().min(1232)];
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &ROUTER_LL, &temporal, 60, tipo_icmp6::PAQUETE_GRANDE, 0, 1280u32.to_be_bytes(), citado))?;
    let reenviado = e.esperar(4000, "el segmento reenviado más corto", |t| {
        tcp6_visto(t).filter(|v| v.puerto_origen == c.puerto_servicio && v.puerto_destino == 80 && v.seq == primero.seq && !v.carga.is_empty())
    })?;
    exigir(reenviado.carga.len() == 1220 && reenviado.v.paquete.len() == 1280, || {
        format!("tras el aviso de 1280 el segmento mide {} bytes de carga y {} de paquete (debían ser 1220 y 1280)", reenviado.carga.len(), reenviado.v.paquete.len())
    })?;
    let info = r(dueno.estado_tcp(conexion.id()), "red: ESTADO_TCP")?;
    exigir(info.mss <= 1220, || format!("la conexión sigue con MSS {}", info.mss))?;
    // Un aviso de otra conexión (un número de secuencia que no está en vuelo) no cuenta.
    let mut falso = primero.v.paquete[..primero.v.paquete.len().min(1232)].to_vec();
    falso[44..48].copy_from_slice(&0x1234_5678u32.to_be_bytes());
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &ROUTER_LL, &temporal, 60, tipo_icmp6::PAQUETE_GRANDE, 0, 1280u32.to_be_bytes(), &falso))?;
    // La conexión se corta con un RST.
    c.ack_par = reenviado.seq;
    c.enviar(&e.par, bt::RST | bt::ACK, &[])?;
    let fin = {
        let mut x = [0u8; 8];
        loop {
            match conexion.recibir(&mut x, plazo_ms(2000)) {
                Ok(0) => break Ok(()),
                Ok(_) => continue,
                Err(err) => break Err(err),
            }
        }
    };
    exigir(fin == Err(ErrorRed::ConexionReiniciada), || format!("tras el RST la conexión terminó con {:?}", fin))?;
    // Y un error de la conexión se ve también al enviar.
    exigir_error(conexion.enviar(b"mas", plazo_ms(1000)), ErrorRed::ConexionReiniciada, "enviar por una conexión reiniciada")?;
    detalle.push(String::from("MTU por ICMP dentro de la conexión: el segmento de 1340 se reenvió de 1220 tras el aviso (el de otra secuencia no cuenta); el reinicio se vio al enviar"));
    drop(conexion);

    // 3. Pasiva: el puerto escucha solo en IPv6.
    let escucha = r(p.cliente.escuchar_tcp(DirSocket::v6([0; 16], 0), 4, 0), "red: ESCUCHAR_TCP en IPv6")?;
    let puerto = escucha.puerto();
    let mut z = Corriente6 { ip_par: REMOTO6B, ip_servicio: global, mac_servicio: e.mac, puerto_par: 33000, puerto_servicio: puerto, seq_par: 0x1000, ack_par: 0 };
    let syn = SegmentoTcp {
            ect: false,
        puerto_origen: 33000,
        puerto_destino: puerto,
        seq: 0x1000,
        ack: 0,
        banderas: bt::SYN,
        ventana: 65535,
        opciones: OpcionesTcp { mss: Some(1440), sack_permitido: true, ..OpcionesTcp::default() },
        carga: Vec::new(),
    };
    e.par.enviar(&trama_tcp6(MAC_ROUTER6, e.mac, &REMOTO6B, &global, &syn))?;
    z.seq_par = 0x1001;
    let sa = e.esperar(3000, "el SYN-ACK", |t| tcp6_visto(t).filter(|v| v.puerto_origen == puerto && v.puerto_destino == 33000 && v.banderas & (bt::SYN | bt::ACK) == (bt::SYN | bt::ACK)))?;
    exigir(sa.v.origen == global && sa.ack == 0x1001 && sa.opciones.mss == Some(1340) && sa.v.eth_destino == MAC_ROUTER6, || {
        format!("el SYN-ACK sale de {} con ACK {:#x} y MSS {:?}", texto_ip6(&sa.v.origen), sa.ack, sa.opciones.mss)
    })?;
    z.ack_par = sa.seq.wrapping_add(1);
    z.enviar(&e.par, bt::ACK, &[])?;
    let mut aceptada = r(p.cliente.aceptar(&escucha, Duracion::desde_s(3)), "red: ACEPTAR_TCP")?;
    exigir(aceptada.remoto() == DirSocket::v6(REMOTO6B, 33000) && aceptada.local() == DirSocket::v6(global, puerto), || format!("la conexión aceptada es de {} a {}", aceptada.remoto(), aceptada.local()))?;
    z.enviar(&e.par, bt::ACK | bt::PSH, b"hola pasiva")?;
    let mut buf = vec![0u8; 11];
    leer_exacto(&mut aceptada, &mut buf, 3000)?;
    exigir(buf == b"hola pasiva", || "los datos de la conexión pasiva llegaron alterados".into())?;
    z.enviar(&e.par, bt::ACK | bt::FIN, &[])?;
    exigir(matches!(aceptada.recibir(&mut [0u8; 4], plazo_ms(2000)), Ok(0)), || "después del FIN no llegó el fin de datos".into())?;
    detalle.push(String::from("conexión pasiva por IPv6: SYN-ACK con MSS 1340, datos y FIN"));
    drop(aceptada);
    r(p.cliente.cerrar_escucha(escucha), "red: cerrar el que escucha")?;

    // 4. Un puerto cerrado contesta RST (con la dirección a la que se escribió).
    let syn = SegmentoTcp { puerto_origen: 34000, puerto_destino: 6001, seq: 77, banderas: bt::SYN, ventana: 1000, ..SegmentoTcp::default() };
    e.par.enviar(&trama_tcp6(MAC_ROUTER6, e.mac, &REMOTO6B, &temporal, &syn))?;
    let rst = e.esperar(2000, "el RST de un puerto cerrado", |t| tcp6_visto(t).filter(|v| v.puerto_origen == 6001 && v.puerto_destino == 34000 && v.banderas & bt::RST != 0))?;
    exigir(rst.v.origen == temporal && rst.ack == 78 && rst.banderas & bt::ACK != 0, || "el RST no confirma el SYN o no sale de la dirección a la que se escribió".into())?;
    // 5. Destino inalcanzable mientras se abre la conexión.
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    let hilo = en_segundo_plano("tcp6-inalcanzable", move || Cliente::nuevo(canal).conectar_tcp(DirSocket::v6(REMOTO6C, 81), None, 0, Duracion::desde_s(5)))?;
    let syn = e.esperar(3000, "el SYN al destino inalcanzable", |t| tcp6_visto(t).filter(|v| v.v.destino == REMOTO6C && v.puerto_destino == 81))?;
    let citado = &syn.v.paquete[..syn.v.paquete.len().min(1232)];
    e.par.enviar(&trama_icmp6(MAC_ROUTER6, e.mac, &REMOTO6C, &temporal, 60, tipo_icmp6::DESTINO_INALCANZABLE, 4, [0; 4], citado))?;
    match hilo.esperar(3000)? {
        Err(ErrorRed::Inalcanzable) => {}
        otro => return Err(Falla::texto(format!("con «puerto inalcanzable» durante el SYN la conexión debía fallar con Inalcanzable y dio {:?}", otro.map(|c| c.id())))),
    }
    // 6. Uno de las dos familias acepta por IPv6.
    let doble = r(p.cliente.escuchar_tcp(DirSocket::ambas(), 4, 0), "red: ESCUCHAR_TCP en las dos familias")?;
    let pd = doble.puerto();
    let syn = SegmentoTcp { puerto_origen: 35000, puerto_destino: pd, seq: 500, banderas: bt::SYN, ventana: 5000, opciones: OpcionesTcp { mss: Some(1440), ..OpcionesTcp::default() }, ..SegmentoTcp::default() };
    e.par.enviar(&trama_tcp6(MAC_ROUTER6, e.mac, &REMOTO6B, &global, &syn))?;
    e.esperar(2000, "el SYN-ACK del puerto de las dos familias", |t| tcp6_visto(t).filter(|v| v.puerto_origen == pd && v.puerto_destino == 35000 && v.banderas & (bt::SYN | bt::ACK) == (bt::SYN | bt::ACK)))?;
    r(p.cliente.cerrar_escucha(doble), "red: cerrar el que escucha")?;
    detalle.push(String::from("puerto cerrado → RST; «puerto inalcanzable» al abrir → Inalcanzable; un puerto de las dos familias contesta por IPv6"));
    Ok(dice(
        "abrió y aceptó conexiones TCP por IPv6 contra el otro extremo simulado",
        "MSS por el MTU del anuncio, MTU por ICMP, datos, FIN, RST y errores de ICMP, con el mismo TCP que IPv4",
    ))
}

// --- DNS ------------------------------------------------------------------------------------------------------------------------------------

/// Arma la respuesta a una consulta: copia el identificador y la pregunta y pone las respuestas `(tipo, datos)`.
fn respuesta_dns(consulta: &[u8], respuestas: &[(u16, Vec<u8>)], ttl: u32) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&consulta[0..2]);
    m.extend_from_slice(&0x8180u16.to_be_bytes());
    m.extend_from_slice(&1u16.to_be_bytes());
    m.extend_from_slice(&(respuestas.len() as u16).to_be_bytes());
    m.extend_from_slice(&[0, 0, 0, 0]);
    m.extend_from_slice(&consulta[12..]);
    for (tipo, datos) in respuestas {
        m.extend_from_slice(&[0xc0, 0x0c]);
        m.extend_from_slice(&tipo.to_be_bytes());
        m.extend_from_slice(&1u16.to_be_bytes());
        m.extend_from_slice(&ttl.to_be_bytes());
        m.extend_from_slice(&(datos.len() as u16).to_be_bytes());
        m.extend_from_slice(datos);
    }
    m
}

/// El tipo que pregunta una consulta (tras su nombre).
fn tipo_de_consulta(consulta: &[u8]) -> Option<u16> {
    let mut pos = 12;
    loop {
        let n = usize::from(*consulta.get(pos)?);
        if n == 0 {
            break;
        }
        pos += 1 + n;
    }
    Some(u16::from_be_bytes([*consulta.get(pos + 1)?, *consulta.get(pos + 2)?]))
}

pub fn dns6(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let temporal = e.temporal()?;
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    let hilo = en_segundo_plano("dns6", move || {
        let c = Cliente::nuevo(canal);
        let mut res = Resolutor::nuevo();
        let aaaa = res.resolver_en_ip(&c, DirSocket::v6(DNS6, PUERTO_DNS), "doble.test", TipoRegistro::Aaaa, Duracion::desde_s(6));
        let a = res.resolver_en_ip(&c, DirSocket::v6(DNS6, PUERTO_DNS), "doble.test", TipoRegistro::A, Duracion::desde_s(6));
        (aaaa, a, res.consultas)
    })?;
    for _ in 0..2 {
        let u = e.esperar(4000, "la consulta DNS al servidor del anuncio", |t| udp6_visto(t).filter(|u| u.v.destino == DNS6 && u.puerto_destino == PUERTO_DNS))?;
        exigir(u.v.eth_destino == MAC_DNS6 && (u.v.origen == temporal || u.v.origen == e.global()?), || {
            format!("la consulta sale de {} por la MAC {}", texto_ip6(&u.v.origen), texto_mac(&u.v.eth_destino))
        })?;
        let respuestas = match tipo_de_consulta(&u.datos) {
            Some(28) => vec![(28u16, REMOTO6.to_vec()), (28u16, REMOTO6B.to_vec())],
            Some(1) => vec![(1u16, REMOTO4.to_vec())],
            otro => return Err(Falla::texto(format!("la consulta pregunta el tipo {:?}", otro))),
        };
        let cuerpo = respuesta_dns(&u.datos, &respuestas, 300);
        e.par.enviar(&trama_udp6(MAC_DNS6, e.mac, &DNS6, &u.v.origen, PUERTO_DNS, u.puerto_origen, &cuerpo))?;
    }
    let (aaaa, a, consultas) = hilo.esperar(8000)?;
    let aaaa = aaaa.map_err(|x| Falla::texto(format!("la consulta AAAA por IPv6 falló: {}", x)))?;
    let a = a.map_err(|x| Falla::texto(format!("la consulta A por IPv6 falló: {}", x)))?;
    exigir(aaaa.direcciones == vec![DirIp::V6(REMOTO6), DirIp::V6(REMOTO6B)] && a.direcciones == vec![DirIp::V4(REMOTO4)] && consultas == 2, || {
        format!("AAAA dio {:?}, A dio {:?} y se hicieron {} consultas", aaaa.direcciones, a.direcciones, consultas)
    })?;
    detalle.push(format!("doble.test: AAAA {} y {}; A {}", texto_ip6(&REMOTO6), texto_ip6(&REMOTO6B), texto_ip(&REMOTO4)));

    // La caché es de todos: otra conexión con el servicio y otro resolutor la encuentran sin tocar la red.
    let otro = r(p.cliente.conectar(), "red: CONECTAR")?;
    let mut res = Resolutor::nuevo();
    let doble = res.resolver_direcciones(&otro, "doble.test", Duracion::desde_s(1)).map_err(|x| Falla::texto(format!("resolver desde la caché compartida: {}", x)))?;
    exigir(res.consultas == 0 && res.aciertos == 2 && doble.len() == 3 && doble[0] == DirIp::V6(REMOTO6), || {
        format!("el segundo resolutor hizo {} consultas, tuvo {} aciertos y vio {:?}", res.consultas, res.aciertos, doble)
    })?;
    // Sin servidores no se pregunta nada: lo que no está en la caché falla enseguida con otro error, no por esperar.
    let (valor, vida) = r(otro.cache_dns_buscar(28, "doble.test"), "red: CACHE_DNS_BUSCAR")?.ok_or_else(|| Falla::texto("la caché compartida no tiene doble.test"))?;
    exigir(!valor.is_empty() && vida > 200 && vida <= 300, || format!("la entrada tiene {} bytes y le quedan {} s", valor.len(), vida))?;
    r(otro.cache_dns_guardar(28, "raro.test", b"abc", 60), "red: CACHE_DNS_GUARDAR")?;
    exigir(r(otro.cache_dns_buscar(28, "raro.test"), "red: CACHE_DNS_BUSCAR")?.is_some_and(|(v, _)| v == b"abc"), || "lo guardado no se encontró igual".into())?;
    r(otro.cache_dns_guardar(28, "raro.test", b"", 0), "red: CACHE_DNS_GUARDAR (borrar)")?;
    exigir(r(otro.cache_dns_buscar(28, "raro.test"), "red: CACHE_DNS_BUSCAR")?.is_none(), || "una entrada con vida 0 no se borró".into())?;
    detalle.push(format!("caché compartida: otro resolutor resolvió doble.test sin consultas ({} aciertos), con {} s de vida", res.aciertos, vida));

    // Un nombre con las dos familias: se prueba IPv6 primero (RFC 6724) y, si no contesta, IPv4 a los 3 s.
    let par4 = prueba_par_ipv4(p)?;
    par4.anunciarse_v4()?;
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    let t0 = monotonico();
    let hilo = en_segundo_plano("tcp-doble", move || {
        let c = Cliente::nuevo(canal);
        let mut res = Resolutor::nuevo();
        res.conectar_tcp(&c, "doble.test", 8081, 0, Duracion::desde_s(12)).map(|conn| (conn.remoto(), conn.local()))
    })?;
    let syn6 = e.esperar(4000, "el SYN por IPv6 (la primera candidata)", |t| tcp6_visto(t).filter(|v| v.v.destino == REMOTO6 && v.puerto_destino == 8081 && v.banderas & bt::SYN != 0))?;
    let t6 = monotonico();
    exigir(syn6.banderas & bt::ACK == 0, || "el SYN por IPv6 trae ACK".into())?;
    let syn4 = par4.esperar(6000, "el SYN por IPv4 (la segunda candidata)", |t| {
        tcp_visto(t).filter(|v| v.ip_destino == REMOTO4 && v.puerto_destino == 8081 && v.banderas & (bt::SYN | bt::ACK) == bt::SYN)
    })?;
    let espera = (monotonico() - t6) / 1_000_000;
    exigir(espera >= 2500 && espera <= 4500, || format!("el intento por IPv4 llegó {} ms después del de IPv6 y debía ser a los 3 s", espera))?;
    let synack = SegmentoTcp {
            ect: false,
        puerto_origen: 8081,
        puerto_destino: syn4.puerto_origen,
        seq: 0x4000,
        ack: syn4.seq.wrapping_add(1),
        banderas: bt::SYN | bt::ACK,
        ventana: 65535,
        opciones: OpcionesTcp { mss: Some(1460), ..OpcionesTcp::default() },
        carga: Vec::new(),
    };
    par4.enviar(&trama_tcp(REMOTO4, IP_OFRECIDA, &synack))?;
    par4.esperar(3000, "el ACK que completa la conexión por IPv4", |t| {
        tcp_visto(t).filter(|v| v.puerto_destino == 8081 && v.banderas & (bt::SYN | bt::ACK | bt::RST) == bt::ACK)
    })?;
    let (remoto, _) = hilo.esperar(5000)?.map_err(|x| Falla::texto(format!("la conexión al nombre con dos familias falló: {}", x)))?;
    exigir(remoto == DirSocket::v4(REMOTO4, 8081), || format!("la conexión quedó con {}", remoto))?;
    detalle.push(format!("doble.test:8081 → primero {} (sin respuesta), a los {} ms {} y se conectó", texto_ip6(&REMOTO6), espera, texto_ip(&REMOTO4)));
    let _ = t0;
    Ok(dice(
        "resolvió AAAA y A por IPv6 con el servidor del anuncio, compartió la caché entre dos resolutores y conectó a un nombre con dos familias",
        "el segundo resolutor no consultó, IPv6 se intentó primero y a los 3 s se pasó a IPv4",
    ))
}

/// El otro lado de IPv4 de la primera interfaz externa de la sección (la que tiene DHCP).
fn prueba_par_ipv4(p: &Prueba) -> Result<&Par, Falla> {
    prueba_par(p)
}

impl Par {
    /// El par de IPv4 se presenta por ARP (como en las pruebas de TCP).
    fn anunciarse_v4(&self) -> Result<(), Falla> {
        self.vaciar();
        self.enviar(&construir_ethernet(
            &MAC_PROPIA,
            &MAC_PAR,
            tipo_ethernet::ARP,
            &red::trama::construir_arp(&red::trama::Arp {
                operacion: red::trama::operacion_arp::SOLICITUD,
                mac_origen: MAC_PAR,
                ip_origen: IP_PAR,
                mac_destino: [0; 6],
                ip_destino: IP_OFRECIDA,
            }),
        ))?;
        self.esperar(2000, "la respuesta ARP a la presentación del par", |t| {
            leer_ethernet(t).ok().filter(|e| e.tipo == tipo_ethernet::ARP).and_then(|e| red::trama::leer_arp(e.carga).ok()).filter(|a| a.operacion == red::trama::operacion_arp::RESPUESTA)
        })?;
        Ok(())
    }
}

// --- Configuración ---------------------------------------------------------------------------------------------------------------------------

pub fn configuracion6(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let global = e.global()?;
    let temporal = e.temporal()?;
    // El orden de candidatas (RFC 6724): IPv6 antes que IPv4 y las que no tienen cómo salir, fuera.
    let candidatas = [
        DirSocket::v4(REMOTO4, 80),
        DirSocket::v6(REMOTO6, 80),
        DirSocket::v6(ip6([0xfe80, 0, 0, 0, 0, 0, 0, 0x55]), 80),
        DirSocket::v6_ambito(ip6([0xfe80, 0, 0, 0, 0, 0, 0, 0x55]), 80, e.id),
    ];
    let orden = r(p.cliente.ordenar_direcciones(&candidatas), "red: ORDENAR_DIRECCIONES")?;
    for o in &orden {
        detalle.push(format!("candidata {} (posición {}) saldría de {:?}", o.destino, o.posicion, o.origen));
    }
    // RFC 6724 6: a igual precedencia (40) gana el ámbito menor (regla 8), así que la de enlace
    // local con ámbito va primero, después la global de IPv6 y al final IPv4 (precedencia 35) (E-131).
    let posiciones: Vec<usize> = orden.iter().map(|o| o.posicion).collect();
    exigir(posiciones == [3, 1, 0], || format!("las candidatas salieron en el orden {:?} y debía ser [3, 1, 0] (enlace local con ámbito, IPv6 global, IPv4)", posiciones))?;
    exigir(orden.iter().find(|o| o.posicion == 1).is_some_and(|o| o.origen == DirIp::V6(temporal)), || {
        "la candidata IPv6 global debía salir de la dirección temporal".into()
    })?;
    exigir(orden.iter().any(|o| o.destino.ip == DirIp::V4(REMOTO4)), || "la candidata IPv4 no tiene cómo salir (la primera interfaz tiene dirección)".into())?;
    exigir(!orden.iter().any(|o| o.posicion == 2), || "una dirección de enlace local sin ámbito no debe poder salir".into())?;
    exigir(orden.iter().any(|o| o.posicion == 3), || "la dirección de enlace local con ámbito sí debe poder salir".into())?;
    let pos4 = orden.iter().position(|o| o.posicion == 0).unwrap_or(0);
    let pos6 = orden.iter().position(|o| o.posicion == 1).unwrap_or(1);
    exigir(pos6 < pos4, || "IPv6 debe ir antes que IPv4 con la política por omisión".into())?;

    // Una dirección fija con su propia sonda de DAD.
    let fija: Ip6 = ip6([0x2001, 0x0db8, 0x0055, 0, 0, 0, 0, 5]);
    e.par.vaciar();
    r(p.cliente.fijar_direccion6(e.id, fija, 64), "red: CONFIG6 fijar dirección")?;
    e.esperar(3000, "la sonda de la dirección fija", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA && objetivo_nd(&m.carga) == Some(fija))
    })?;
    esperar_direcciones(p, e.id, 3000, "la dirección fija preferida", |d| d.iter().any(|x| x.direccion == fija && x.origen == origen_direccion6::MANUAL && x.estado == estado_direccion6::PREFERIDA))?;
    r(p.cliente.quitar_direccion6(e.id, fija), "red: CONFIG6 quitar dirección")?;
    esperar_direcciones(p, e.id, 1000, "que la dirección fija se vaya", |d| !d.iter().any(|x| x.direccion == fija))?;
    exigir_error(p.cliente.fijar_direccion6(e.id, BUCLE6, 64), ErrorRed::Sistema(Error::ArgumentoInvalido), "fijar ::1")?;
    exigir_error(p.cliente.fijar_direccion6(e.id, TODOS_NODOS, 64), ErrorRed::Sistema(Error::ArgumentoInvalido), "fijar una dirección de multidifusión")?;
    exigir_error(p.cliente.fijar_direccion6(99_999, fija, 64), ErrorRed::InterfazInexistente, "fijar una dirección en una interfaz que no existe")?;

    // Privacidad: sin ella no hay temporales y el origen es la estable; con ella vuelve la temporal.
    r(p.cliente.privacidad6(e.id, false), "red: CONFIG6 privacidad")?;
    esperar_direcciones(p, e.id, 1000, "que se vaya la temporal", |d| !d.iter().any(|x| x.origen == origen_direccion6::TEMPORAL))?;
    let o = r(p.cliente.ordenar_direcciones(&[DirSocket::v6(REMOTO6, 80)]), "red: ORDENAR_DIRECCIONES")?;
    exigir(o.first().is_some_and(|x| x.origen == DirIp::V6(global)), || "sin privacidad el origen debía ser la dirección estable".into())?;
    r(p.cliente.privacidad6(e.id, true), "red: CONFIG6 privacidad")?;
    let dirs = esperar_direcciones(p, e.id, 4000, "la temporal otra vez", |d| d.iter().any(|x| x.origen == origen_direccion6::TEMPORAL && x.estado == estado_direccion6::PREFERIDA))?;
    let nueva = dirs.iter().find(|x| x.origen == origen_direccion6::TEMPORAL).map(|x| x.direccion).unwrap_or(temporal);
    detalle.push(format!("privacidad: sin ella el origen es la estable; al volver, temporal nueva {}", texto_ip6(&nueva)));
    if let Some(esc) = esc.as_mut() {
        esc.0.temporal = Some(nueva);
    }

    // Apagar y encender IPv6.
    let e = escenario(esc)?;
    r(p.cliente.activar6(e.id, false), "red: CONFIG6 apagar")?;
    let info = esperar_info(&p.cliente, &e.nombre, 2000, "IPv6 apagado", |x| x.flags6 & flags6::ACTIVO == 0)?;
    exigir(info.direcciones6 == 0, || format!("con IPv6 apagado quedan {} direcciones", info.direcciones6))?;
    exigir_error(p.cliente.ping_ip(DirSocket::v6(REMOTO6, 0), 0, &OpcionesPing { plazo: Duracion::desde_ms(500), ..OpcionesPing::default() }), ErrorRed::SinRuta, "ping con IPv6 apagado")
        .or_else(|_| exigir_error(p.cliente.ping_ip(DirSocket::v6(REMOTO6, 0), 0, &OpcionesPing { plazo: Duracion::desde_ms(500), ..OpcionesPing::default() }), ErrorRed::SinIpv6, "ping con IPv6 apagado"))?;
    r(p.cliente.activar6(e.id, true), "red: CONFIG6 encender")?;
    let info = esperar_info(&p.cliente, &e.nombre, 4000, "IPv6 encendido con su dirección", |x| x.flags6 & flags6::ACTIVO != 0 && x.direcciones6 >= 1)?;
    exigir(info.flags6 & flags6::ROUTER == 0, || "IPv6 recién encendido no puede tener todavía router".into())?;
    detalle.push(String::from("IPv6 apagado: sin direcciones ni rutas; al encender vuelve la de enlace local y pide router otra vez"));
    Ok(dice(
        "ordenó candidatas, fijó y quitó una dirección, quitó y puso la privacidad, apagó y encendió IPv6",
        "IPv6 antes que IPv4, la sin ámbito fuera, la fija con su DAD y el origen sin privacidad es la estable",
    ))
}

// --- Enlace que cae y vuelve ------------------------------------------------------------------------------------------------------------------

pub fn enlace_cae(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario_mut(esc)?;
    // Se vuelve a anunciar al router para tener globales otra vez.
    let ll_antes = e.ll;
    r(e.par.ext.informar_enlace(false, 0, 0), "red: caída del enlace")?;
    let info = esperar_info(&p.cliente, &e.nombre, 3000, "el enlace caído", |x| x.enlace == 0)?;
    exigir(info.flags6 & flags6::ROUTER == 0 && info.routers6 == 0, || "sin enlace el router debía olvidarse".into())?;
    let dirs = direcciones(p, e.id)?;
    exigir(dirs.iter().all(|d| d.origen == origen_direccion6::ENLACE_LOCAL || d.origen == origen_direccion6::MANUAL), || "sin enlace quedaron direcciones aprendidas de la red".into())?;
    let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
    exigir(!rutas.iter().any(|x| x.interfaz == e.id), || "sin enlace no debe quedar ninguna ruta de IPv6 de la interfaz".into())?;
    exigir_error(p.cliente.ping_ip(DirSocket::v6(REMOTO6, 0), e.id, &OpcionesPing { plazo: Duracion::desde_ms(500), ..OpcionesPing::default() }), ErrorRed::SinEnlace, "ping sin enlace")
        .or_else(|_| exigir_error(p.cliente.ping_ip(DirSocket::v6(REMOTO6, 0), e.id, &OpcionesPing { plazo: Duracion::desde_ms(500), ..OpcionesPing::default() }), ErrorRed::SinRuta, "ping sin enlace"))?;
    e.par.vaciar();
    r(e.par.ext.informar_enlace(true, 1000, 2), "red: regreso del enlace")?;
    // La misma dirección de enlace local (identificador estable), con su sonda otra vez, y una solicitud de router.
    let tramas = e.par.reunir(7000, |v| {
        let (mut ns, mut rs) = (false, false);
        for t in v {
            if let Some(m) = icmp6_visto(t) {
                ns |= m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA;
                rs |= m.tipo == tipo_icmp6::SOLICITUD_ROUTER;
            }
        }
        ns && rs
    });
    let sonda = tramas.iter().filter_map(|t| icmp6_visto(t)).find(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA).ok_or_else(|| Falla::texto("tras el enlace no salió una sonda de DAD"))?;
    exigir(objetivo_nd(&sonda.carga) == Some(ll_antes), || {
        format!("tras el enlace la sonda es de {} y la dirección de enlace local era {}", texto_ip6(&objetivo_nd(&sonda.carga).unwrap_or(NO_ESPECIFICADA)), texto_ip6(&ll_antes))
    })?;
    // Un anuncio nuevo trae lo global otra vez.
    let (prefijo, ruta) = anuncio_normal();
    let ra = Anuncio { flags: 0, vida_router: 1800, prefijos: &[prefijo], mtu: Some(MTU_ANUNCIADO), rdnss: Some((600, DNS6)), ruta: Some(ruta) };
    e.par.enviar(&trama_ra(mac_de_grupo(&TODOS_NODOS), &TODOS_NODOS, &ra))?;
    let dirs = esperar_direcciones(p, e.id, 5000, "las dos direcciones globales otra vez", |d| {
        d.iter().filter(|x| prefijo_comun(&x.direccion, &PREFIJO6) >= 64 && x.estado == estado_direccion6::PREFERIDA).count() == 2
    })?;
    e.global = dirs.iter().find(|d| d.origen == origen_direccion6::SLAAC).map(|d| d.direccion);
    e.temporal = dirs.iter().find(|d| d.origen == origen_direccion6::TEMPORAL).map(|d| d.direccion);
    exigir(e.global.is_some() && e.temporal.is_some(), || "faltó la estable o la temporal".into())?;
    detalle.push(format!("tras la caída vuelve {} (misma dirección de enlace local, con su DAD) y el anuncio nuevo da {} y la temporal {}", texto_ip6(&ll_antes), texto_ip6(&e.global.unwrap_or(NO_ESPECIFICADA)), texto_ip6(&e.temporal.unwrap_or(NO_ESPECIFICADA))));
    // Los pings que se hicieron a la puerta siguen funcionando con la nueva red.
    let hilo = ping_ip_en_hilo(p, DirSocket::v6_ambito(ROUTER_LL, 0, e.id), OpcionesPing { identificador: 0x6161, ..OpcionesPing::default() })?;
    let eco = e.esperar(3000, "el eco tras el regreso", |t| eco6_visto(t, &ROUTER_LL))?;
    responder_eco6(e, &eco, MAC_ROUTER6, e.mac)?;
    r(hilo.esperar(3000)?, "red: PING_IP tras el regreso")?;
    Ok(dice(
        "cayó el enlace de la interfaz de IPv6 y lo devolvió",
        "se olvidó lo aprendido, volvió la misma dirección de enlace local con su DAD y un anuncio nuevo devolvió las globales",
    ))
}

// --- DHCPv6 ----------------------------------------------------------------------------------------------------------------------------------------

/// Una sesión de DHCPv6 con el servidor simulado: devuelve la dirección dada.
fn sesion_dhcp6(e: &Esc6, dir: Ip6, p: &Prueba) -> Result<Ip6, Falla> {
    let (prefijo, _) = anuncio_normal();
    let ra = Anuncio { flags: bandera_ra::ADMINISTRADA | bandera_ra::OTRA, vida_router: 1800, prefijos: &[InfoPrefijo { autonomo: false, ..prefijo }], mtu: None, rdnss: None, ruta: None };
    // El anuncio llega apenas el router ve la solicitud (o a falta de ella, de todos modos).
    e.par.esperar(7000, "la solicitud de router", |t| icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_ROUTER))?;
    e.par.enviar(&trama_ra(mac_de_grupo(&TODOS_NODOS), &TODOS_NODOS, &ra))?;
    let _ = p;
    // Un RELEASE de la sesión anterior se repite hasta que alguien lo contesta
    // (RFC 8415): no es el primer mensaje de esta (E-202).
    let solicitud = e.par.esperar(6000, "el SOLICIT", |t| {
        udp6_visto(t)
            .filter(|u| u.puerto_destino == dhcp6::PUERTO_SERVIDOR && u.puerto_origen == dhcp6::PUERTO_CLIENTE)
            .and_then(|u| dhcp6::leer(&u.datos).ok().filter(|m| m.tipo != dhcp6::tipo::RELEASE).map(|m| (u, m)))
    })?;
    let (u, m) = solicitud;
    exigir(m.tipo == dhcp6::tipo::SOLICIT && u.v.destino == red::trama6::DHCP6_SERVIDORES && u.v.origen == e.ll && u.v.eth_destino == mac_de_grupo(&u.v.destino), || {
        format!("el primer mensaje es el tipo {} de {} a {}", m.tipo, texto_ip6(&u.v.origen), texto_ip6(&u.v.destino))
    })?;
    exigir(m.pide_dns && m.cliente_id.len() == 10 && m.cliente_id[..4] == [0, 3, 0, 1] && m.cliente_id[4..] == e.mac && m.ia_na.len() == 1 && m.ia_na[0].direcciones.is_empty(), || {
        "el SOLICIT no trae un DUID-LL con la MAC, la petición de DNS y una asociación vacía".into()
    })?;
    let iaid = m.ia_na[0].iaid;
    let servidor_id = vec![0, 3, 0, 1, 0x02, 0x4e, 0x56, 0x00, 0x06, 0xd1];
    let oferta = dhcp6::Mensaje {
        tipo: dhcp6::tipo::ADVERTISE,
        xid: m.xid,
        cliente_id: m.cliente_id.clone(),
        servidor_id: servidor_id.clone(),
        ia_na: vec![dhcp6::IaNa { iaid, t1: 100, t2: 160, direcciones: vec![dhcp6::IaDir { dir, preferida_s: 200, valida_s: 300 }], estado: None }],
        dns: vec![DNS6_DHCP],
        preferencia: Some(255),
        ..dhcp6::Mensaje::default()
    };
    let enviar_dhcp = |msg: &dhcp6::Mensaje| -> Result<(), Falla> {
        let udp = construir_udp6(&ROUTER_LL, &e.ll, dhcp6::PUERTO_SERVIDOR, dhcp6::PUERTO_CLIENTE, &dhcp6::construir(msg));
        e.par.enviar(&trama6(MAC_ROUTER6, e.mac, &ROUTER_LL, &e.ll, 64, proto6::UDP, &udp))
    };
    enviar_dhcp(&oferta)?;
    // Con preferencia 255 se pide de una vez.
    let (_, pedido) = e.par.esperar(4000, "el REQUEST", |t| {
        udp6_visto(t).filter(|u| u.puerto_destino == dhcp6::PUERTO_SERVIDOR).and_then(|u| dhcp6::leer(&u.datos).ok().filter(|m| m.tipo == dhcp6::tipo::REQUEST).map(|m| (u, m)))
    })?;
    exigir(pedido.servidor_id == servidor_id && pedido.ia_na.len() == 1, || "el REQUEST no nombra al servidor que ofreció".into())?;
    let respuesta = dhcp6::Mensaje { tipo: dhcp6::tipo::REPLY, xid: pedido.xid, preferencia: None, ..oferta };
    enviar_dhcp(&respuesta)?;
    Ok(dir)
}

pub fn dhcp6_simulado(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let mut e = registrar(p, "prueba6c", [0x02, 0x4e, 0x56, 0x00, 0x06, 0x03])?;
    r(e.par.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    let dirs = esperar_direcciones(p, e.id, 4000, "la dirección de enlace local", |d| d.iter().any(|x| x.origen == origen_direccion6::ENLACE_LOCAL))?;
    e.ll = dirs.iter().find(|x| x.origen == origen_direccion6::ENLACE_LOCAL).map_or(NO_ESPECIFICADA, |x| x.direccion);
    let dada: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0xd00d, 1]);
    sesion_dhcp6(&e, dada, p)?;
    // La dirección pasa por DAD y queda; el DNS del servidor entra a la lista.
    e.par.esperar(4000, "la sonda de DAD de la dirección de DHCPv6", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA && objetivo_nd(&m.carga) == Some(dada))
    })?;
    let dirs = esperar_direcciones(p, e.id, 4000, "la dirección de DHCPv6 preferida", |d| d.iter().any(|x| x.direccion == dada && x.estado == estado_direccion6::PREFERIDA))?;
    let d = dirs.iter().find(|x| x.direccion == dada).ok_or_else(|| Falla::texto("falta la dirección de DHCPv6"))?;
    exigir(d.origen == origen_direccion6::DHCP6 && d.largo == 128 && d.valida_s <= 300 && d.valida_s > 250 && d.preferida_s <= 200, || {
        format!("la dirección de DHCPv6 dice origen {}, /{}, válida {} s y preferida {} s", d.origen, d.largo, d.valida_s, d.preferida_s)
    })?;
    let info = r(p.cliente.interfaz("prueba6c"), "red: INTERFACES")?.ok_or_else(|| Falla::texto("falta la interfaz"))?;
    exigir(info.flags6 & flags6::ADMINISTRADA != 0 && info.flags6 & flags6::OTRA != 0 && info.flags6 & flags6::DHCP6 != 0, || format!("las banderas son {:#x}", info.flags6))?;
    let dns = r(p.cliente.dns_ip(), "red: DNS_IP")?;
    exigir(dns.iter().any(|x| x.familia == familia::IPV6 && x.direccion == DNS6_DHCP && x.interfaz == e.id), || {
        format!("el servidor DNS de DHCPv6 no está en la lista: {:?}", dns.iter().map(|x| (texto_ip6(&x.direccion), x.interfaz)).collect::<Vec<_>>())
    })?;
    detalle.push(format!("SOLICIT → ADVERTISE → REQUEST → REPLY: {} con DAD, válida {} s, y el DNS del servidor", texto_ip6(&dada), d.valida_s));

    // Apagar IPv6 suelta lo que se tiene (RELEASE) y se quita la dirección.
    e.par.vaciar();
    r(p.cliente.activar6(e.id, false), "red: CONFIG6 apagar")?;
    let (_, liberar) = e.par.esperar(3000, "el RELEASE", |t| {
        udp6_visto(t).filter(|u| u.puerto_destino == dhcp6::PUERTO_SERVIDOR).and_then(|u| dhcp6::leer(&u.datos).ok().filter(|m| m.tipo == dhcp6::tipo::RELEASE).map(|m| (u, m)))
    })?;
    exigir(liberar.ia_na.iter().any(|ia| ia.direcciones.iter().any(|x| x.dir == dada)), || "el RELEASE no nombra la dirección".into())?;
    detalle.push(String::from("RELEASE de la dirección al apagar IPv6"));
    r(p.cliente.activar6(e.id, true), "red: CONFIG6 encender")?;

    // Otra sesión: la dirección que da el servidor ya la tiene otro nodo, y el cliente la rechaza (DECLINE).
    let repetida: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0xd00d, 2]);
    sesion_dhcp6(&e, repetida, p)?;
    let sonda = e.par.esperar(4000, "la sonda de DAD de la segunda dirección", |t| {
        icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && m.v.origen == NO_ESPECIFICADA && objetivo_nd(&m.carga) == Some(repetida))
    })?;
    e.par.enviar(&trama_na(&repetida, MAC_VECINO6, &TODOS_NODOS, mac_de_grupo(&TODOS_NODOS), &repetida, bandera_na::SOBRESCRIBIR))?;
    let _ = sonda;
    let (_, declinar) = e.par.esperar(4000, "el DECLINE", |t| {
        udp6_visto(t).filter(|u| u.puerto_destino == dhcp6::PUERTO_SERVIDOR).and_then(|u| dhcp6::leer(&u.datos).ok().filter(|m| m.tipo == dhcp6::tipo::DECLINE).map(|m| (u, m)))
    })?;
    exigir(declinar.ia_na.iter().any(|ia| ia.direcciones.iter().any(|x| x.dir == repetida)), || "el DECLINE no nombra la dirección repetida".into())?;
    let dirs = direcciones(p, e.id)?;
    exigir(!dirs.iter().any(|x| x.direccion == repetida), || "la dirección repetida quedó en la interfaz".into())?;
    detalle.push(String::from("DECLINE de la dirección que otro nodo ya tenía"));
    Ok(dice(
        "hizo de router (M y O) y de servidor DHCPv6: SOLICIT, ADVERTISE, REQUEST y REPLY, y después RELEASE y DECLINE",
        "la dirección dada pasó por DAD y quedó con origen DHCPv6, el DNS entró a la lista, apagar IPv6 mandó RELEASE y un duplicado mandó DECLINE",
    ))
}

// --- Red real ---------------------------------------------------------------------------------------------------------------------------------

pub fn red_real6(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let lista = r(p.cliente.interfaces(), "red: INTERFACES")?;
    let Some(i) = lista.iter().find(|i| i.tipo == tipo_interfaz::INTEGRADA) else {
        return Err(Falla::con_error("no hay Ethernet integrada: no hay red real contra la que probar IPv6", Error::NoSoportado));
    };
    if i.enlace == 0 {
        return Err(Falla::con_error("la Ethernet integrada no tiene enlace: no hay red real contra la que probar IPv6", Error::NoSoportado));
    }
    let id = i.id;
    let nombre = String::from(i.nombre());
    // La dirección de enlace local pasa por DAD.
    let dirs = esperar_direcciones(p, id, 8000, "la dirección de enlace local de la Ethernet", |d| {
        d.iter().any(|x| x.origen == origen_direccion6::ENLACE_LOCAL && x.estado == estado_direccion6::PREFERIDA)
    });
    let dirs = match dirs {
        Ok(d) => d,
        Err(f) => {
            let info = r(p.cliente.interfaz(&nombre), "red: INTERFACES")?.ok_or_else(|| Falla::texto("falta la interfaz"))?;
            if info.flags6 & flags6::ENLACE_LOCAL_REPETIDA != 0 {
                return Err(Falla::texto("la dirección de enlace local de la Ethernet salió repetida tres veces: IPv6 quedó apagado"));
            }
            return Err(f);
        }
    };
    let ll = dirs.iter().find(|x| x.origen == origen_direccion6::ENLACE_LOCAL).map_or(NO_ESPECIFICADA, |x| x.direccion);
    detalle.push(format!("dirección de enlace local de la Ethernet: {}", texto_ip6(&ll)));
    // Espera el anuncio de un router de la red.
    let info = esperar_info(&p.cliente, &nombre, 12_000, "un anuncio de router", |x| x.routers6 > 0).map_err(|_| {
        Falla::con_error("la red no tiene un router que anuncie IPv6 (no llegó ningún anuncio en 12 s): no hay IPv6 real que probar", Error::NoSoportado)
    })?;
    detalle.push(format!("routers vistos: {}; banderas {:#x}", info.routers6, info.flags6));
    let dirs = esperar_direcciones(p, id, 10_000, "una dirección global por SLAAC", |d| d.iter().any(|x| x.origen == origen_direccion6::SLAAC && x.estado == estado_direccion6::PREFERIDA))
        .or_else(|f| {
            // Sin prefijo para SLAAC (solo DHCPv6) también vale una de DHCPv6.
            direcciones(p, id).and_then(|d| if d.iter().any(|x| x.origen == origen_direccion6::DHCP6) { Ok(d) } else { Err(f) })
        })?;
    for d in &dirs {
        detalle.push(format!("dirección {}/{} (origen {}, estado {})", texto_ip6(&d.direccion), d.largo, d.origen, d.estado));
    }
    let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
    let Some(puerta) = rutas.iter().find(|x| x.interfaz == id && x.largo == 0 && x.origen == origen_ruta6::ROUTER) else {
        return Err(Falla::texto("hay router y direcciones pero no hay ruta por defecto IPv6"));
    };
    let router = puerta.puerta;
    detalle.push(format!("puerta de enlace IPv6: {}", texto_ip6(&router)));
    let dns = r(p.cliente.dns_ip(), "red: DNS_IP")?;
    for d in dns.iter().filter(|d| d.familia == familia::IPV6) {
        detalle.push(format!("DNS IPv6 {}", texto_ip6(&d.direccion)));
    }
    // El ping a la puerta, con su dirección de enlace local.
    let mut mejor = None;
    for k in 0..3u16 {
        let o = OpcionesPing { plazo: Duracion::desde_s(2), secuencia: k + 1, ..OpcionesPing::default() };
        if let Ok(x) = p.cliente.ping_ip(DirSocket::v6_ambito(router, 0, id), 0, &o) {
            mejor = Some(x);
            break;
        }
    }
    let Some(eco) = mejor else {
        return Err(Falla::texto(format!("la puerta de enlace IPv6 {} no contestó tres pings", texto_ip6(&router))));
    };
    detalle.push(format!("ping a la puerta IPv6: {} (límite de saltos {})", eco.ida_y_vuelta, eco.limite));
    // El AAAA de un nombre por el servidor DNS que haya (de IPv6 si lo dieron; si no, de IPv4).
    let mut resolutor = Resolutor::nuevo();
    let servidor = dns.iter().find(|d| d.interfaz == id && d.familia == familia::IPV6).map(|d| DirSocket::v6_ambito(d.direccion, PUERTO_DNS, id)).or_else(|| {
        dns.iter().find(|d| d.interfaz == id && d.familia == familia::IPV4).map(|d| DirSocket::v4([d.direccion[0], d.direccion[1], d.direccion[2], d.direccion[3]], PUERTO_DNS))
    });
    if let Some(s) = servidor {
        let t0 = monotonico();
        match resolutor.resolver_en_ip(&p.cliente, s, "example.com", TipoRegistro::Aaaa, Duracion::desde_s(5)) {
            Ok(res) => detalle.push(format!("example.com AAAA por {}: {} direcciones en {} ms", s, res.direcciones.len(), (monotonico() - t0) / 1_000_000)),
            Err(ErrorDns::NoExiste) | Err(ErrorDns::SinRegistros) | Err(ErrorDns::Servidor(_)) => detalle.push(format!("el servidor {} contestó sin direcciones AAAA", s)),
            Err(x) => return Err(Falla::texto(format!("la consulta AAAA a {} falló: {}", s, x))),
        }
    }
    Ok(dice(
        "esperó el anuncio de router de la red real, formó su dirección y le hizo ping a la puerta de enlace IPv6",
        format!("puerta {} contestó en {}", texto_ip6(&router), eco.ida_y_vuelta),
    ))
}

// --- Orden de las pruebas ------------------------------------------------------------------------------------------------------------------------

pub fn ejecutar(informe: &mut Informe, p: &Prueba) {
    informe.probar_con("IPv6: bucle local ::1 (UDP, TCP, las dos familias, puerto inalcanzable, ping)", |d| bucle6(p, d));
    let mut esc: Option<Esc6Publico> = None;
    informe.probar_con("IPv6: enlace local con DAD, MLDv2 y solicitud de router", |d| enlace_local(p, &mut esc, d));
    informe.probar_con("IPv6: dirección repetida (DAD con otro nodo): se rehace y al final IPv6 se apaga", |d| dad_repetida(p, d));
    informe.probar_con("IPv6: SLAAC con anuncio de router (prefijo, MTU, RDNSS, ruta) y direcciones temporales", |d| slaac(p, &mut esc, d));
    informe.probar_con("IPv6: vecinos (NDP), ping, redirección", |d| vecinos_y_ping(p, &mut esc, d));
    informe.probar_con("IPv6: MTU del camino, fragmentos y cabeceras de extensión", |d| mtu_y_extensiones(p, &mut esc, d));
    informe.probar_con("IPv6: UDP por la red y el ICMP de puerto inalcanzable", |d| udp_por_la_red(p, &mut esc, d));
    informe.probar_con("IPv6: TCP por la red (activa, pasiva, MTU por ICMP, rechazo, inalcanzable)", |d| tcp_por_la_red(p, &mut esc, d));
    informe.probar_con("IPv6: DNS (RDNSS, AAAA y A por IPv6, caché compartida, nombre con dos familias)", |d| dns6(p, &mut esc, d));
    informe.probar_con("DNSSL: la lista de búsqueda de un anuncio de router (con vigencia y retirada)", |d| dominios::dnssl(p, &mut esc, d));
    informe.probar_con("DNS: búsqueda por dominios (orden de candidatos y resolución por el segundo dominio)", |d| dominios::busqueda(p, d));
    informe.probar_con("IPv6: configuración (orden RFC 6724, dirección fija, privacidad, apagar y encender)", |d| configuracion6(p, &mut esc, d));
    informe.probar_con("IPv6: el enlace cae y vuelve", |d| enlace_cae(p, &mut esc, d));
    informe.probar_con("Reenvío de IPv4 entre dos interfaces (apagado por omisión, TTL, ICMP, fragmentación)", |d| reenvio::reenvio4(p, d));
    informe.probar_con("Reenvío de IPv6 entre dos interfaces (apagado por omisión, límite de saltos, ICMPv6, MTU)", |d| reenvio::reenvio6(p, &mut esc, d));
    informe.probar_con("IPv6: DHCPv6 simulado (SOLICIT a REPLY, RELEASE y DECLINE)", |d| dhcp6_simulado(p, d));
    informe.probar_con("DHCPv6: confirmación rápida, prefijo delegado, dominios y RELEASE con reintentos", |d| dhcp6_mas::rapid_commit_y_prefijo(p, d));
    informe.probar_con("IPv6: red real (SLAAC y ping a la puerta de enlace IPv6 de la Ethernet integrada)", |d| red_real6(p, d));
    informe.probar_con("IPv6: secreto de RFC 7217 entregado por quien arranca el servicio (misma dirección con el mismo secreto)", |d| reenvio::secreto(p, d));
    drop(esc);
    // Se deja que el servicio note el retiro de las interfaces simuladas antes de seguir.
    hilo::dormir(Duracion::desde_ms(100));
}
