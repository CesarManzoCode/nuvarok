//! Formatos de la red tal como van por el cable: Ethernet, ARP, IPv4, ICMP,
//! UDP y DHCP. Son funciones puras sobre bytes: no tocan aparatos ni
//! llamadas, así que las usan igual el servicio (la pila) y quien necesite
//! armar o leer tramas por su cuenta (por ejemplo el programa que maneja una
//! interfaz externa, o las pruebas de `inicio`, que hacen de la otra punta).
//!
//! Todo número de varios bytes va en orden de red (el byte más significativo
//! primero). Una trama que no se puede leer devuelve el motivo exacto en un
//! texto (`&'static str`), para que quien la descarte pueda contarlo y
//! mostrarlo.

use alloc::string::String;
use alloc::vec::Vec;

/// Dirección Ethernet (MAC).
pub type Mac = [u8; 6];
/// Dirección IPv4.
pub type Ip4 = [u8; 4];

/// Dirección de difusión de Ethernet.
pub const MAC_DIFUSION: Mac = [0xff; 6];
/// `0.0.0.0`.
pub const IP_NINGUNA: Ip4 = [0; 4];
/// `255.255.255.255`.
pub const IP_DIFUSION: Ip4 = [0xff; 4];

/// Largo de la cabecera Ethernet (destino, origen, tipo).
pub const LARGO_CABECERA_ETHERNET: usize = 14;
/// Una trama más corta que esto (sin CRC) se rellena con ceros al enviarla.
pub const TRAMA_MINIMA: usize = 60;
/// Trama más larga que maneja la pila (sin CRC ni etiqueta de VLAN).
pub const TRAMA_MAXIMA: usize = 1514;
/// Carga más larga de una trama Ethernet (MTU por omisión).
pub const MTU_ETHERNET: usize = 1500;

/// Tipos de Ethernet.
pub mod tipo_ethernet {
    pub const IPV4: u16 = 0x0800;
    pub const ARP: u16 = 0x0806;
}

/// Protocolos de IPv4.
pub mod protocolo_ip {
    pub const ICMP: u8 = 1;
    pub const UDP: u8 = 17;
}

/// Operaciones de ARP.
pub mod operacion_arp {
    pub const SOLICITUD: u16 = 1;
    pub const RESPUESTA: u16 = 2;
}

/// Tipos de ICMP que la pila usa.
pub mod tipo_icmp {
    pub const RESPUESTA_ECO: u8 = 0;
    pub const DESTINO_INALCANZABLE: u8 = 3;
    pub const SOLICITUD_ECO: u8 = 8;
    pub const TIEMPO_EXCEDIDO: u8 = 11;
}

// --- Suma de comprobación -----------------------------------------------------------------

/// Suma de palabras de 16 bits (complemento a uno sin plegar ni negar). Un
/// byte final suelto cuenta como el byte alto de una palabra.
pub fn suma_palabras(datos: &[u8], inicial: u32) -> u32 {
    let mut suma = inicial;
    let mut pares = datos.chunks_exact(2);
    for p in &mut pares {
        suma = suma.wrapping_add(u32::from(u16::from_be_bytes([p[0], p[1]])));
    }
    if let [ultimo] = pares.remainder() {
        suma = suma.wrapping_add(u32::from(*ultimo) << 8);
    }
    suma
}

/// Pliega la suma a 16 bits y la niega: la suma de comprobación de Internet.
pub fn plegar(mut suma: u32) -> u16 {
    while suma >> 16 != 0 {
        suma = (suma & 0xffff) + (suma >> 16);
    }
    !(suma as u16)
}

/// Suma de comprobación de Internet de `datos`. Sobre un mensaje con su suma
/// ya puesta da 0 si es correcto.
pub fn comprobacion(datos: &[u8]) -> u16 {
    plegar(suma_palabras(datos, 0))
}

// --- Ethernet -----------------------------------------------------------------------------

/// Una trama Ethernet leída (sin CRC).
#[derive(Clone, Copy, Debug)]
pub struct Ethernet<'a> {
    pub destino: Mac,
    pub origen: Mac,
    pub tipo: u16,
    pub carga: &'a [u8],
}

/// Lee la cabecera de una trama Ethernet.
pub fn leer_ethernet(trama: &[u8]) -> Result<Ethernet<'_>, &'static str> {
    if trama.len() < LARGO_CABECERA_ETHERNET {
        return Err("trama más corta que la cabecera Ethernet (14 bytes)");
    }
    let mut destino = [0u8; 6];
    let mut origen = [0u8; 6];
    destino.copy_from_slice(&trama[0..6]);
    origen.copy_from_slice(&trama[6..12]);
    Ok(Ethernet {
        destino,
        origen,
        tipo: u16::from_be_bytes([trama[12], trama[13]]),
        carga: &trama[LARGO_CABECERA_ETHERNET..],
    })
}

/// Arma una trama Ethernet, rellenada con ceros hasta `TRAMA_MINIMA`.
pub fn construir_ethernet(destino: &Mac, origen: &Mac, tipo: u16, carga: &[u8]) -> Vec<u8> {
    let largo = (LARGO_CABECERA_ETHERNET + carga.len()).max(TRAMA_MINIMA);
    let mut trama = Vec::with_capacity(largo);
    trama.extend_from_slice(destino);
    trama.extend_from_slice(origen);
    trama.extend_from_slice(&tipo.to_be_bytes());
    trama.extend_from_slice(carga);
    trama.resize(largo, 0);
    trama
}

/// `true` si la dirección es de grupo (difusión o multidifusión).
pub fn es_de_grupo(mac: &Mac) -> bool {
    mac[0] & 1 != 0
}

// --- ARP ----------------------------------------------------------------------------------

/// Un mensaje ARP de Ethernet/IPv4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arp {
    pub operacion: u16,
    pub mac_origen: Mac,
    pub ip_origen: Ip4,
    pub mac_destino: Mac,
    pub ip_destino: Ip4,
}

/// Largo de un mensaje ARP de Ethernet/IPv4.
pub const LARGO_ARP: usize = 28;

/// Lee un mensaje ARP (la carga de una trama de tipo ARP).
pub fn leer_arp(carga: &[u8]) -> Result<Arp, &'static str> {
    if carga.len() < LARGO_ARP {
        return Err("ARP más corto que 28 bytes");
    }
    if u16::from_be_bytes([carga[0], carga[1]]) != 1 {
        return Err("ARP de un tipo de red que no es Ethernet");
    }
    if u16::from_be_bytes([carga[2], carga[3]]) != tipo_ethernet::IPV4 || carga[4] != 6 || carga[5] != 4 {
        return Err("ARP de un protocolo que no es IPv4");
    }
    let mut mac_origen = [0u8; 6];
    let mut ip_origen = [0u8; 4];
    let mut mac_destino = [0u8; 6];
    let mut ip_destino = [0u8; 4];
    mac_origen.copy_from_slice(&carga[8..14]);
    ip_origen.copy_from_slice(&carga[14..18]);
    mac_destino.copy_from_slice(&carga[18..24]);
    ip_destino.copy_from_slice(&carga[24..28]);
    Ok(Arp {
        operacion: u16::from_be_bytes([carga[6], carga[7]]),
        mac_origen,
        ip_origen,
        mac_destino,
        ip_destino,
    })
}

/// Los 28 bytes de un mensaje ARP.
pub fn construir_arp(a: &Arp) -> [u8; LARGO_ARP] {
    let mut b = [0u8; LARGO_ARP];
    b[0..2].copy_from_slice(&1u16.to_be_bytes());
    b[2..4].copy_from_slice(&tipo_ethernet::IPV4.to_be_bytes());
    b[4] = 6;
    b[5] = 4;
    b[6..8].copy_from_slice(&a.operacion.to_be_bytes());
    b[8..14].copy_from_slice(&a.mac_origen);
    b[14..18].copy_from_slice(&a.ip_origen);
    b[18..24].copy_from_slice(&a.mac_destino);
    b[24..28].copy_from_slice(&a.ip_destino);
    b
}

// --- IPv4 ---------------------------------------------------------------------------------

/// Un paquete IPv4 leído.
#[derive(Clone, Copy, Debug)]
pub struct Ipv4<'a> {
    pub origen: Ip4,
    pub destino: Ip4,
    pub protocolo: u8,
    pub ttl: u8,
    pub identificacion: u16,
    /// Es un fragmento (más fragmentos o desplazamiento distinto de 0): la
    /// pila no reensambla.
    pub fragmentado: bool,
    pub carga: &'a [u8],
}

/// Lee un paquete IPv4 y comprueba su versión, su largo y su suma.
pub fn leer_ipv4(carga: &[u8]) -> Result<Ipv4<'_>, &'static str> {
    if carga.len() < 20 {
        return Err("paquete IPv4 más corto que 20 bytes");
    }
    if carga[0] >> 4 != 4 {
        return Err("la versión del paquete IP no es 4");
    }
    let cabecera = usize::from(carga[0] & 0x0f) * 4;
    if cabecera < 20 || cabecera > carga.len() {
        return Err("largo de cabecera IPv4 inválido");
    }
    let total = usize::from(u16::from_be_bytes([carga[2], carga[3]]));
    if total < cabecera || total > carga.len() {
        return Err("largo total de IPv4 inválido");
    }
    if comprobacion(&carga[..cabecera]) != 0 {
        return Err("suma de comprobación de la cabecera IPv4 incorrecta");
    }
    let mut origen = [0u8; 4];
    let mut destino = [0u8; 4];
    origen.copy_from_slice(&carga[12..16]);
    destino.copy_from_slice(&carga[16..20]);
    let fragmento = u16::from_be_bytes([carga[6], carga[7]]);
    Ok(Ipv4 {
        origen,
        destino,
        protocolo: carga[9],
        ttl: carga[8],
        identificacion: u16::from_be_bytes([carga[4], carga[5]]),
        fragmentado: fragmento & 0x3fff != 0,
        carga: &carga[cabecera..total],
    })
}

/// Arma un paquete IPv4 sin opciones y con «no fragmentar».
pub fn construir_ipv4(origen: &Ip4, destino: &Ip4, protocolo: u8, ttl: u8, identificacion: u16, carga: &[u8]) -> Vec<u8> {
    let total = 20 + carga.len();
    let mut p = Vec::with_capacity(total);
    p.push(0x45);
    p.push(0);
    p.extend_from_slice(&(total as u16).to_be_bytes());
    p.extend_from_slice(&identificacion.to_be_bytes());
    p.extend_from_slice(&0x4000u16.to_be_bytes());
    p.push(ttl);
    p.push(protocolo);
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(origen);
    p.extend_from_slice(destino);
    let suma = comprobacion(&p[..20]);
    p[10..12].copy_from_slice(&suma.to_be_bytes());
    p.extend_from_slice(carga);
    p
}

// --- ICMP ---------------------------------------------------------------------------------

/// Un mensaje ICMP leído.
#[derive(Clone, Copy, Debug)]
pub struct Icmp<'a> {
    pub tipo: u8,
    pub codigo: u8,
    /// Los 4 bytes después de la suma (en eco: identificador y secuencia).
    pub resto: [u8; 4],
    pub carga: &'a [u8],
}

/// Lee un mensaje ICMP y comprueba su suma.
pub fn leer_icmp(carga: &[u8]) -> Result<Icmp<'_>, &'static str> {
    if carga.len() < 8 {
        return Err("ICMP más corto que 8 bytes");
    }
    if comprobacion(carga) != 0 {
        return Err("suma de comprobación de ICMP incorrecta");
    }
    Ok(Icmp { tipo: carga[0], codigo: carga[1], resto: [carga[4], carga[5], carga[6], carga[7]], carga: &carga[8..] })
}

/// Arma un mensaje ICMP con su suma.
pub fn construir_icmp(tipo: u8, codigo: u8, resto: [u8; 4], carga: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(8 + carga.len());
    m.push(tipo);
    m.push(codigo);
    m.extend_from_slice(&[0, 0]);
    m.extend_from_slice(&resto);
    m.extend_from_slice(carga);
    let suma = comprobacion(&m);
    m[2..4].copy_from_slice(&suma.to_be_bytes());
    m
}

// --- UDP ----------------------------------------------------------------------------------

/// Un datagrama UDP leído.
#[derive(Clone, Copy, Debug)]
pub struct Udp<'a> {
    pub puerto_origen: u16,
    pub puerto_destino: u16,
    pub carga: &'a [u8],
}

fn suma_pseudocabecera(origen: &Ip4, destino: &Ip4, largo_udp: usize) -> u32 {
    let mut s = suma_palabras(origen, 0);
    s = suma_palabras(destino, s);
    s = s.wrapping_add(u32::from(protocolo_ip::UDP));
    s.wrapping_add(largo_udp as u32)
}

/// Lee un datagrama UDP. Si trae suma (distinta de 0) se comprueba.
pub fn leer_udp<'a>(origen: &Ip4, destino: &Ip4, carga: &'a [u8]) -> Result<Udp<'a>, &'static str> {
    if carga.len() < 8 {
        return Err("UDP más corto que 8 bytes");
    }
    let largo = usize::from(u16::from_be_bytes([carga[4], carga[5]]));
    if largo < 8 || largo > carga.len() {
        return Err("largo de UDP inválido");
    }
    let suma = u16::from_be_bytes([carga[6], carga[7]]);
    if suma != 0 && plegar(suma_palabras(&carga[..largo], suma_pseudocabecera(origen, destino, largo))) != 0 {
        return Err("suma de comprobación de UDP incorrecta");
    }
    Ok(Udp {
        puerto_origen: u16::from_be_bytes([carga[0], carga[1]]),
        puerto_destino: u16::from_be_bytes([carga[2], carga[3]]),
        carga: &carga[8..largo],
    })
}

/// Arma un datagrama UDP con su suma (0 se envía como 0xffff).
pub fn construir_udp(origen: &Ip4, destino: &Ip4, puerto_origen: u16, puerto_destino: u16, carga: &[u8]) -> Vec<u8> {
    let largo = 8 + carga.len();
    let mut d = Vec::with_capacity(largo);
    d.extend_from_slice(&puerto_origen.to_be_bytes());
    d.extend_from_slice(&puerto_destino.to_be_bytes());
    d.extend_from_slice(&(largo as u16).to_be_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(carga);
    let mut suma = plegar(suma_palabras(&d, suma_pseudocabecera(origen, destino, largo)));
    if suma == 0 {
        suma = 0xffff;
    }
    d[6..8].copy_from_slice(&suma.to_be_bytes());
    d
}

// --- DHCP ---------------------------------------------------------------------------------

/// Lo que cambia entre DHCP y BOOTP: puertos, tipos de mensaje y la cookie.
pub mod dhcp {
    pub const PUERTO_SERVIDOR: u16 = 67;
    pub const PUERTO_CLIENTE: u16 = 68;

    /// Valores de la opción 53 (tipo de mensaje).
    pub mod tipo {
        pub const DISCOVER: u8 = 1;
        pub const OFFER: u8 = 2;
        pub const REQUEST: u8 = 3;
        pub const DECLINE: u8 = 4;
        pub const ACK: u8 = 5;
        pub const NAK: u8 = 6;
        pub const RELEASE: u8 = 7;
        pub const INFORM: u8 = 8;
    }

    /// Valor del campo `op` de BOOTP.
    pub const PETICION: u8 = 1;
    pub const RESPUESTA: u8 = 2;
}

/// Un mensaje DHCP (BOOTP con opciones) para Ethernet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MensajeDhcp {
    /// `dhcp::PETICION` o `dhcp::RESPUESTA`.
    pub op: u8,
    pub xid: u32,
    pub segundos: u16,
    /// Bit de difusión: el servidor responde por difusión.
    pub difusion: bool,
    pub ciaddr: Ip4,
    pub yiaddr: Ip4,
    pub siaddr: Ip4,
    pub giaddr: Ip4,
    pub chaddr: Mac,
    /// Opción 53.
    pub tipo: u8,
    /// Opción 1.
    pub mascara: Option<Ip4>,
    /// Opción 3.
    pub routers: Vec<Ip4>,
    /// Opción 6.
    pub dns: Vec<Ip4>,
    /// Opción 51 (segundos).
    pub arrendamiento: Option<u32>,
    /// Opción 58 (segundos).
    pub t1: Option<u32>,
    /// Opción 59 (segundos).
    pub t2: Option<u32>,
    /// Opción 54.
    pub servidor: Option<Ip4>,
    /// Opción 50.
    pub ip_pedida: Option<Ip4>,
    /// Opción 56 (texto de un NAK).
    pub mensaje: Option<String>,
}

const COOKIE_DHCP: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
const LARGO_BOOTP: usize = 236;

fn ip_de(bytes: &[u8]) -> Option<Ip4> {
    if bytes.len() < 4 { None } else { Some([bytes[0], bytes[1], bytes[2], bytes[3]]) }
}

fn lista_ip(bytes: &[u8]) -> Vec<Ip4> {
    bytes.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
}

fn u32_de(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 4 { None } else { Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])) }
}

/// Lee un mensaje DHCP (la carga de un datagrama UDP de los puertos 67/68).
pub fn leer_dhcp(c: &[u8]) -> Result<MensajeDhcp, &'static str> {
    if c.len() < LARGO_BOOTP + 4 {
        return Err("DHCP más corto que la cabecera BOOTP con la cookie");
    }
    if c[1] != 1 || c[2] != 6 {
        return Err("DHCP que no es de Ethernet");
    }
    if c[LARGO_BOOTP..LARGO_BOOTP + 4] != COOKIE_DHCP {
        return Err("DHCP sin la cookie 0x63825363");
    }
    let mut m = MensajeDhcp {
        op: c[0],
        xid: u32::from_be_bytes([c[4], c[5], c[6], c[7]]),
        segundos: u16::from_be_bytes([c[8], c[9]]),
        difusion: c[10] & 0x80 != 0,
        ..MensajeDhcp::default()
    };
    m.ciaddr.copy_from_slice(&c[12..16]);
    m.yiaddr.copy_from_slice(&c[16..20]);
    m.siaddr.copy_from_slice(&c[20..24]);
    m.giaddr.copy_from_slice(&c[24..28]);
    m.chaddr.copy_from_slice(&c[28..34]);
    let mut i = LARGO_BOOTP + 4;
    while i < c.len() {
        let codigo = c[i];
        i += 1;
        match codigo {
            0 => continue,
            255 => break,
            _ => {}
        }
        let Some(&largo) = c.get(i) else { return Err("opción DHCP cortada: falta su largo") };
        let largo = usize::from(largo);
        i += 1;
        let Some(valor) = c.get(i..i + largo) else { return Err("opción DHCP cortada: falta su valor") };
        i += largo;
        match codigo {
            1 => m.mascara = ip_de(valor),
            3 => m.routers = lista_ip(valor),
            6 => m.dns = lista_ip(valor),
            50 => m.ip_pedida = ip_de(valor),
            51 => m.arrendamiento = u32_de(valor),
            53 => m.tipo = valor.first().copied().unwrap_or(0),
            54 => m.servidor = ip_de(valor),
            56 => m.mensaje = Some(String::from_utf8_lossy(valor).into_owned()),
            58 => m.t1 = u32_de(valor),
            59 => m.t2 = u32_de(valor),
            _ => {}
        }
    }
    if m.tipo == 0 {
        return Err("DHCP sin la opción 53 (tipo de mensaje)");
    }
    Ok(m)
}

fn opcion(salida: &mut Vec<u8>, codigo: u8, valor: &[u8]) {
    salida.push(codigo);
    salida.push(valor.len() as u8);
    salida.extend_from_slice(valor);
}

fn opcion_ips(salida: &mut Vec<u8>, codigo: u8, ips: &[Ip4]) {
    // Una opción lleva a lo más 255 bytes: 63 direcciones.
    let ips = &ips[..ips.len().min(63)];
    salida.push(codigo);
    salida.push((ips.len() * 4) as u8);
    for ip in ips {
        salida.extend_from_slice(ip);
    }
}

/// Arma un mensaje DHCP. De una petición (`op` = 1) agrega además el
/// identificador de cliente (opción 61), la lista de lo que se pide (55) y el
/// nombre del equipo (12); el resultado mide al menos 300 bytes.
pub fn construir_dhcp(m: &MensajeDhcp) -> Vec<u8> {
    let mut b = alloc::vec![0u8; LARGO_BOOTP];
    b[0] = m.op;
    b[1] = 1;
    b[2] = 6;
    b[4..8].copy_from_slice(&m.xid.to_be_bytes());
    b[8..10].copy_from_slice(&m.segundos.to_be_bytes());
    if m.difusion {
        b[10] = 0x80;
    }
    b[12..16].copy_from_slice(&m.ciaddr);
    b[16..20].copy_from_slice(&m.yiaddr);
    b[20..24].copy_from_slice(&m.siaddr);
    b[24..28].copy_from_slice(&m.giaddr);
    b[28..34].copy_from_slice(&m.chaddr);
    b.extend_from_slice(&COOKIE_DHCP);
    opcion(&mut b, 53, &[m.tipo]);
    if let Some(mascara) = &m.mascara {
        opcion(&mut b, 1, mascara);
    }
    if !m.routers.is_empty() {
        opcion_ips(&mut b, 3, &m.routers);
    }
    if !m.dns.is_empty() {
        opcion_ips(&mut b, 6, &m.dns);
    }
    if let Some(ip) = &m.ip_pedida {
        opcion(&mut b, 50, ip);
    }
    if let Some(s) = m.arrendamiento {
        opcion(&mut b, 51, &s.to_be_bytes());
    }
    if let Some(ip) = &m.servidor {
        opcion(&mut b, 54, ip);
    }
    if let Some(s) = m.t1 {
        opcion(&mut b, 58, &s.to_be_bytes());
    }
    if let Some(s) = m.t2 {
        opcion(&mut b, 59, &s.to_be_bytes());
    }
    if let Some(texto) = &m.mensaje {
        let bytes = texto.as_bytes();
        opcion(&mut b, 56, &bytes[..bytes.len().min(255)]);
    }
    if m.op == dhcp::PETICION {
        let mut id = Vec::with_capacity(7);
        id.push(1);
        id.extend_from_slice(&m.chaddr);
        opcion(&mut b, 61, &id);
        // Máscara, puerta, DNS, nombre de dominio, arrendamiento, T1 y T2.
        opcion(&mut b, 55, &[1, 3, 6, 15, 51, 58, 59]);
        opcion(&mut b, 12, b"nuvarok");
    }
    b.push(255);
    if b.len() < 300 {
        b.resize(300, 0);
    }
    b
}
