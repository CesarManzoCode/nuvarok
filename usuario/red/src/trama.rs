//! Formatos de la red tal como van por el cable: Ethernet, ARP, IPv4 (con sus
//! fragmentos), ICMP, UDP, TCP y DHCP. Son funciones puras sobre bytes: no tocan aparatos ni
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
/// Dirección IPv6 (los formatos propios de IPv6 están en `trama6.rs`).
pub type Ip6 = [u8; 16];

/// Una dirección IP de cualquiera de las dos familias. TCP, los sockets y el
/// cliente identifican a los extremos con esto para que sumar IPv6 no obligue
/// a rehacerlos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirIp {
    V4(Ip4),
    V6(Ip6),
}

impl DirIp {
    /// La dirección IPv4, si lo es.
    pub fn v4(&self) -> Option<Ip4> {
        match self {
            DirIp::V4(a) => Some(*a),
            DirIp::V6(_) => None,
        }
    }

    /// Los 16 bytes de la dirección (una IPv4 va en los primeros 4, el resto en 0).
    pub fn bytes16(&self) -> [u8; 16] {
        match self {
            DirIp::V4(a) => {
                let mut b = [0u8; 16];
                b[..4].copy_from_slice(a);
                b
            }
            DirIp::V6(a) => *a,
        }
    }

    /// Cuántos bytes mide la cabecera IP de esta familia (sin opciones).
    pub fn cabecera_ip(&self) -> usize {
        match self {
            DirIp::V4(_) => 20,
            DirIp::V6(_) => 40,
        }
    }
}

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
    pub const IPV6: u16 = 0x86dd;
}

/// Protocolos de IPv4.
pub mod protocolo_ip {
    pub const ICMP: u8 = 1;
    pub const TCP: u8 = 6;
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

/// Códigos del ICMP «destino inalcanzable» (tipo 3).
pub mod codigo_inalcanzable {
    pub const RED: u8 = 0;
    pub const ANFITRION: u8 = 1;
    pub const PROTOCOLO: u8 = 2;
    pub const PUERTO: u8 = 3;
    /// Hace falta fragmentar y el paquete tiene «no fragmentar» (RFC 1191); en
    /// los 2 últimos bytes del «resto» va el MTU del siguiente salto.
    pub const FRAGMENTACION: u8 = 4;
    pub const RUTA_DE_ORIGEN: u8 = 5;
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
    /// Tipo de servicio (DSCP en los 6 bits altos, ECN en los 2 bajos).
    pub tos: u8,
    pub identificacion: u16,
    /// Es un fragmento (más fragmentos o desplazamiento distinto de 0).
    pub fragmentado: bool,
    /// Bit «no fragmentar».
    pub no_fragmentar: bool,
    /// Bit «más fragmentos».
    pub mas_fragmentos: bool,
    /// Dónde empieza este fragmento dentro del datagrama, en bytes.
    pub desplazamiento: usize,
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
    // Opciones: se saltan, salvo la ruta de origen (LSRR y SSRR), que deja a
    // quien envía elegir el camino y no se acepta (RFC 7126).
    let mut k = 20;
    while k < cabecera {
        match carga[k] {
            0 => break,
            1 => k += 1,
            tipo => {
                let largo = usize::from(*carga.get(k + 1).ok_or("opción IPv4 cortada")?);
                if largo < 2 || k + largo > cabecera {
                    return Err("opción IPv4 mal formada");
                }
                if tipo == 131 || tipo == 137 {
                    return Err("paquete IPv4 con ruta de origen");
                }
                k += largo;
            }
        }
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
        tos: carga[1],
        identificacion: u16::from_be_bytes([carga[4], carga[5]]),
        fragmentado: fragmento & 0x3fff != 0,
        no_fragmentar: fragmento & 0x4000 != 0,
        mas_fragmentos: fragmento & 0x2000 != 0,
        desplazamiento: usize::from(fragmento & 0x1fff) * 8,
        carga: &carga[cabecera..total],
    })
}

/// Arma un paquete IPv4 sin opciones y con «no fragmentar».
pub fn construir_ipv4(origen: &Ip4, destino: &Ip4, protocolo: u8, ttl: u8, identificacion: u16, carga: &[u8]) -> Vec<u8> {
    construir_ipv4_fragmento(origen, destino, protocolo, ttl, identificacion, true, false, 0, carga)
}

/// Arma un paquete IPv4 (o un fragmento de uno): `no_fragmentar` y
/// `mas_fragmentos` son los bits de la cabecera y `desplazamiento` va en
/// unidades de 8 bytes (RFC 791).
pub fn construir_ipv4_fragmento(
    origen: &Ip4,
    destino: &Ip4,
    protocolo: u8,
    ttl: u8,
    identificacion: u16,
    no_fragmentar: bool,
    mas_fragmentos: bool,
    desplazamiento: u16,
    carga: &[u8],
) -> Vec<u8> {
    let total = 20 + carga.len();
    let mut p = Vec::with_capacity(total);
    p.push(0x45);
    p.push(0);
    p.extend_from_slice(&(total as u16).to_be_bytes());
    p.extend_from_slice(&identificacion.to_be_bytes());
    let banderas = (if no_fragmentar { 0x4000u16 } else { 0 }) | (if mas_fragmentos { 0x2000 } else { 0 }) | (desplazamiento & 0x1fff);
    p.extend_from_slice(&banderas.to_be_bytes());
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

/// Pone el byte de tipo de servicio (ECN incluido) en un paquete IPv4 sin
/// opciones ya armado y rehace la suma de su cabecera.
pub fn poner_tos_ipv4(paquete: &mut [u8], tos: u8) {
    if paquete.len() < 20 {
        return;
    }
    paquete[1] = tos;
    paquete[10] = 0;
    paquete[11] = 0;
    let suma = comprobacion(&paquete[..20]);
    paquete[10..12].copy_from_slice(&suma.to_be_bytes());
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
    /// Lista de búsqueda de dominios: la opción 119 (RFC 3397) o, si no viene, el nombre de
    /// dominio de la opción 15.
    pub dominios: Vec<String>,
    /// Opción 42: servidores NTP.
    pub ntp: Vec<Ip4>,
}

/// El tope de nombres de una lista de búsqueda y el largo máximo de uno (RFC 1035 2.3.4).
pub const MAX_DOMINIOS: usize = 8;
pub const MAX_LARGO_DOMINIO: usize = 255;

/// Lee nombres de dominio codificados como etiquetas (`[largo][texto]… 0`), uno tras otro,
/// como van en la opción 119 de DHCP (RFC 3397), la 24 de DHCPv6 (RFC 3646) y la DNSSL de los
/// anuncios de router (RFC 8106). Acepta punteros de compresión hacia atrás dentro de `d`
/// (los usa RFC 3397) y se detiene con el relleno de ceros del final. Un nombre mal formado
/// se descarta junto con lo que le sigue.
pub fn leer_nombres_dominio(d: &[u8]) -> Vec<String> {
    let mut salida: Vec<String> = Vec::new();
    let mut pos = 0;
    while pos < d.len() {
        // El relleno de ceros: un nombre vacío no cuenta.
        if d[pos] == 0 {
            pos += 1;
            continue;
        }
        let Some((nombre, fin)) = leer_un_nombre(d, pos) else { break };
        pos = fin;
        if salida.len() < MAX_DOMINIOS && !salida.contains(&nombre) {
            salida.push(nombre);
        }
    }
    salida
}

/// Un nombre desde `desde`: devuelve el texto (sin punto final, en minúsculas) y dónde sigue.
fn leer_un_nombre(d: &[u8], desde: usize) -> Option<(String, usize)> {
    let mut texto = String::new();
    let mut pos = desde;
    let mut fin: Option<usize> = None;
    let mut saltos = 0;
    loop {
        let largo = usize::from(*d.get(pos)?);
        if largo == 0 {
            pos += 1;
            break;
        }
        if largo & 0xc0 == 0xc0 {
            let b = usize::from(*d.get(pos + 1)?);
            let destino = ((largo & 0x3f) << 8) | b;
            // Solo hacia atrás, y no más de unos cuantos saltos: sin ciclos.
            if destino >= pos || saltos >= 8 {
                return None;
            }
            if fin.is_none() {
                fin = Some(pos + 2);
            }
            saltos += 1;
            pos = destino;
            continue;
        }
        if largo > 63 {
            return None;
        }
        let etiqueta = d.get(pos + 1..pos + 1 + largo)?;
        if !etiqueta.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_') {
            return None;
        }
        if !texto.is_empty() {
            texto.push('.');
        }
        for b in etiqueta {
            texto.push(char::from(b.to_ascii_lowercase()));
        }
        if texto.len() > MAX_LARGO_DOMINIO {
            return None;
        }
        pos += 1 + largo;
    }
    if texto.is_empty() {
        return None;
    }
    Some((texto, fin.unwrap_or(pos)))
}

/// Codifica nombres de dominio como etiquetas, sin comprimir. Un nombre que no se puede
/// codificar (etiqueta vacía o de más de 63 bytes, o más de 255 en total) se deja fuera.
pub fn escribir_nombres_dominio(nombres: &[String]) -> Vec<u8> {
    let mut b = Vec::new();
    for n in nombres {
        let mut codificado = Vec::with_capacity(n.len() + 2);
        let mut bien = !n.is_empty() && n.len() <= MAX_LARGO_DOMINIO;
        for etiqueta in n.trim_end_matches('.').split('.') {
            if etiqueta.is_empty() || etiqueta.len() > 63 {
                bien = false;
                break;
            }
            codificado.push(etiqueta.len() as u8);
            codificado.extend_from_slice(etiqueta.as_bytes());
        }
        if bien {
            codificado.push(0);
            b.extend_from_slice(&codificado);
        }
    }
    b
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
    // La opción 119 puede venir partida en varias (RFC 3396): se juntan antes de leerla.
    let mut busqueda: Vec<u8> = Vec::new();
    let mut dominio: Option<String> = None;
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
            42 => m.ntp = lista_ip(valor),
            50 => m.ip_pedida = ip_de(valor),
            51 => m.arrendamiento = u32_de(valor),
            53 => m.tipo = valor.first().copied().unwrap_or(0),
            54 => m.servidor = ip_de(valor),
            56 => m.mensaje = Some(String::from_utf8_lossy(valor).into_owned()),
            58 => m.t1 = u32_de(valor),
            59 => m.t2 = u32_de(valor),
            119 => busqueda.extend_from_slice(valor),
            15 => {
                let texto = String::from_utf8_lossy(valor);
                let texto = texto.trim_end_matches('\0').trim_end_matches('.').to_ascii_lowercase();
                if !texto.is_empty() && texto.len() <= MAX_LARGO_DOMINIO && texto.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') {
                    dominio = Some(texto);
                }
            }
            _ => {}
        }
    }
    m.dominios = leer_nombres_dominio(&busqueda);
    if m.dominios.is_empty() {
        m.dominios.extend(dominio);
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
    if !m.ntp.is_empty() {
        opcion_ips(&mut b, 42, &m.ntp);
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
    if !m.dominios.is_empty() {
        // La opción 119, partida en trozos de 255 bytes (RFC 3396).
        for trozo in escribir_nombres_dominio(&m.dominios).chunks(255) {
            opcion(&mut b, 119, trozo);
        }
    }
    if m.op == dhcp::PETICION {
        let mut id = Vec::with_capacity(7);
        id.push(1);
        id.extend_from_slice(&m.chaddr);
        opcion(&mut b, 61, &id);
        // Máscara, puerta, DNS, nombre de dominio, NTP, arrendamiento, T1, T2 y lista de búsqueda.
        opcion(&mut b, 55, &[1, 3, 6, 15, 42, 51, 58, 59, 119]);
        opcion(&mut b, 12, b"nuvarok");
    }
    b.push(255);
    if b.len() < 300 {
        b.resize(300, 0);
    }
    b
}

// --- TCP ----------------------------------------------------------------------------------

/// Banderas de la cabecera TCP (el byte 13 entero: `leer_tcp` y
/// `construir_tcp` lo pasan tal cual, ECE y CWR incluidas).
pub mod banderas_tcp {
    pub const FIN: u8 = 0x01;
    pub const SYN: u8 = 0x02;
    pub const RST: u8 = 0x04;
    pub const PSH: u8 = 0x08;
    pub const ACK: u8 = 0x10;
    pub const URG: u8 = 0x20;
    /// ECN-Echo (RFC 3168): en un SYN, junto con CWR, pide ECN; en un SYN-ACK,
    /// solo, lo acepta; en los demás, «llegó un CE».
    pub const ECE: u8 = 0x40;
    /// Congestion Window Reduced (RFC 3168): el que envía ya redujo su ventana.
    pub const CWR: u8 = 0x80;
}

/// Las opciones de TCP que la pila entiende (RFC 9293, 7323 y 2018).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpcionesTcp {
    /// MSS (tipo 2).
    pub mss: Option<u16>,
    /// Escala de ventana (tipo 3), ya acotada a 14 (RFC 7323).
    pub escala: Option<u8>,
    /// SACK permitido (tipo 4).
    pub sack_permitido: bool,
    /// Marca de tiempo (tipo 8): valor propio del que envía y eco.
    pub marca: Option<(u32, u32)>,
    /// Bloques SACK (tipo 5): `[inicio, fin)`; hasta 4.
    pub sack: [(u32, u32); 4],
    pub n_sack: u8,
}

/// Un segmento TCP leído.
#[derive(Clone, Copy, Debug)]
pub struct Tcp<'a> {
    pub puerto_origen: u16,
    pub puerto_destino: u16,
    pub seq: u32,
    pub ack: u32,
    pub banderas: u8,
    pub ventana: u16,
    pub urgente: u16,
    pub opciones: OpcionesTcp,
    pub carga: &'a [u8],
}

/// La suma de la pseudocabecera IPv4 para un segmento TCP o UDP de `largo` bytes.
pub fn suma_pseudocabecera_ip4(origen: &Ip4, destino: &Ip4, protocolo: u8, largo: usize) -> u32 {
    let mut s = suma_palabras(origen, 0);
    s = suma_palabras(destino, s);
    s = s.wrapping_add(u32::from(protocolo));
    s.wrapping_add(largo as u32)
}

fn leer_opciones_tcp(op: &[u8]) -> Result<OpcionesTcp, &'static str> {
    let mut o = OpcionesTcp::default();
    let mut i = 0;
    while i < op.len() {
        match op[i] {
            0 => break,
            1 => i += 1,
            tipo => {
                let largo = usize::from(*op.get(i + 1).ok_or("opción TCP cortada")?);
                if largo < 2 || i + largo > op.len() {
                    return Err("opción TCP mal formada");
                }
                let v = &op[i + 2..i + largo];
                match (tipo, largo) {
                    (2, 4) => o.mss = Some(u16::from_be_bytes([v[0], v[1]])),
                    (3, 3) => o.escala = Some(v[0].min(14)),
                    (4, 2) => o.sack_permitido = true,
                    (8, 10) => {
                        o.marca = Some((
                            u32::from_be_bytes([v[0], v[1], v[2], v[3]]),
                            u32::from_be_bytes([v[4], v[5], v[6], v[7]]),
                        ))
                    }
                    (5, l) if l >= 10 && (l - 2) % 8 == 0 => {
                        o.n_sack = 0;
                        for b in v.chunks_exact(8).take(4) {
                            o.sack[usize::from(o.n_sack)] = (
                                u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
                                u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
                            );
                            o.n_sack += 1;
                        }
                    }
                    _ => {}
                }
                i += largo;
            }
        }
    }
    Ok(o)
}

/// La suma de la pseudocabecera de TCP o UDP para el par de direcciones, de
/// cualquiera de las dos familias (si no son de la misma, 0).
pub fn suma_pseudocabecera_ip(origen: &DirIp, destino: &DirIp, protocolo: u8, largo: usize) -> u32 {
    match (origen, destino) {
        (DirIp::V4(o), DirIp::V4(d)) => suma_pseudocabecera_ip4(o, d, protocolo, largo),
        (DirIp::V6(o), DirIp::V6(d)) => crate::trama6::suma_pseudo6(o, d, protocolo, largo),
        _ => 0,
    }
}

/// Lee un segmento TCP y comprueba su suma con la pseudocabecera de `origen` y
/// `destino` (IPv4).
pub fn leer_tcp<'a>(origen: &Ip4, destino: &Ip4, carga: &'a [u8]) -> Result<Tcp<'a>, &'static str> {
    leer_tcp_dir(&DirIp::V4(*origen), &DirIp::V4(*destino), carga)
}

/// Lee un segmento TCP de cualquiera de las dos familias.
pub fn leer_tcp_dir<'a>(origen: &DirIp, destino: &DirIp, carga: &'a [u8]) -> Result<Tcp<'a>, &'static str> {
    if carga.len() < 20 {
        return Err("TCP más corto que 20 bytes");
    }
    let cabecera = usize::from(carga[12] >> 4) * 4;
    if cabecera < 20 || cabecera > carga.len() {
        return Err("largo de cabecera TCP inválido");
    }
    if plegar(suma_palabras(carga, suma_pseudocabecera_ip(origen, destino, protocolo_ip::TCP, carga.len()))) != 0 {
        return Err("suma de comprobación de TCP incorrecta");
    }
    let opciones = leer_opciones_tcp(&carga[20..cabecera])?;
    Ok(Tcp {
        puerto_origen: u16::from_be_bytes([carga[0], carga[1]]),
        puerto_destino: u16::from_be_bytes([carga[2], carga[3]]),
        seq: u32::from_be_bytes([carga[4], carga[5], carga[6], carga[7]]),
        ack: u32::from_be_bytes([carga[8], carga[9], carga[10], carga[11]]),
        banderas: carga[13],
        ventana: u16::from_be_bytes([carga[14], carga[15]]),
        urgente: u16::from_be_bytes([carga[18], carga[19]]),
        opciones,
        carga: &carga[cabecera..],
    })
}

/// Las opciones de un segmento, en el orden canónico: en un SYN, MSS, SACK
/// permitido, marca de tiempo y escala; en los demás, marca de tiempo y los
/// bloques SACK. Siempre se rellenan con NOP hasta un múltiplo de 4.
fn escribir_opciones_tcp(o: &OpcionesTcp, syn: bool, salida: &mut Vec<u8>) {
    if syn {
        if let Some(m) = o.mss {
            salida.extend_from_slice(&[2, 4]);
            salida.extend_from_slice(&m.to_be_bytes());
        }
        match (o.sack_permitido, o.marca) {
            (true, Some((val, eco))) => {
                salida.extend_from_slice(&[4, 2, 8, 10]);
                salida.extend_from_slice(&val.to_be_bytes());
                salida.extend_from_slice(&eco.to_be_bytes());
            }
            (true, None) => salida.extend_from_slice(&[1, 1, 4, 2]),
            (false, Some((val, eco))) => {
                salida.extend_from_slice(&[1, 1, 8, 10]);
                salida.extend_from_slice(&val.to_be_bytes());
                salida.extend_from_slice(&eco.to_be_bytes());
            }
            (false, None) => {}
        }
        if let Some(w) = o.escala {
            salida.extend_from_slice(&[1, 3, 3, w]);
        }
    } else {
        if let Some((val, eco)) = o.marca {
            salida.extend_from_slice(&[1, 1, 8, 10]);
            salida.extend_from_slice(&val.to_be_bytes());
            salida.extend_from_slice(&eco.to_be_bytes());
        }
        if o.n_sack > 0 {
            salida.extend_from_slice(&[1, 1, 5, 2 + 8 * o.n_sack]);
            for (ini, fin) in o.sack.iter().take(usize::from(o.n_sack)) {
                salida.extend_from_slice(&ini.to_be_bytes());
                salida.extend_from_slice(&fin.to_be_bytes());
            }
        }
    }
    while salida.len() % 4 != 0 {
        salida.push(1);
    }
}

/// Cuántos bytes ocupan las opciones de un segmento que no es SYN.
pub fn largo_opciones_tcp(marca: bool, n_sack: usize) -> usize {
    let mut n = if marca { 12 } else { 0 };
    if n_sack > 0 {
        n += 4 + 8 * n_sack;
    }
    n
}

/// Los campos de un segmento TCP por armar.
#[derive(Clone, Debug, Default)]
pub struct SegmentoTcp {
    pub puerto_origen: u16,
    pub puerto_destino: u16,
    pub seq: u32,
    pub ack: u32,
    pub banderas: u8,
    pub ventana: u16,
    pub opciones: OpcionesTcp,
    pub carga: Vec<u8>,
    /// Va en un paquete IP marcado ECT(0) (RFC 3168): lo pone la capa IP en el
    /// campo ECN de la cabecera; no es parte del segmento.
    pub ect: bool,
}

/// Arma un segmento TCP con su suma; `pseudo` es la suma de la pseudocabecera
/// (`suma_pseudocabecera_ip4`, calculada con el largo que devuelve
/// `largo_tcp`) y `syn` dice qué opciones llevar.
pub fn construir_tcp(pseudo: impl Fn(usize) -> u32, s: &SegmentoTcp) -> Vec<u8> {
    let mut opciones = Vec::with_capacity(40);
    escribir_opciones_tcp(&s.opciones, s.banderas & banderas_tcp::SYN != 0, &mut opciones);
    opciones.truncate(40);
    let cabecera = 20 + opciones.len();
    let largo = cabecera + s.carga.len();
    let mut b = Vec::with_capacity(largo);
    b.extend_from_slice(&s.puerto_origen.to_be_bytes());
    b.extend_from_slice(&s.puerto_destino.to_be_bytes());
    b.extend_from_slice(&s.seq.to_be_bytes());
    b.extend_from_slice(&s.ack.to_be_bytes());
    b.push(((cabecera / 4) as u8) << 4);
    b.push(s.banderas);
    b.extend_from_slice(&s.ventana.to_be_bytes());
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(&opciones);
    b.extend_from_slice(&s.carga);
    let suma = plegar(suma_palabras(&b, pseudo(largo)));
    b[16..18].copy_from_slice(&suma.to_be_bytes());
    b
}

/// Cuánto mide un segmento con estas opciones y esta carga.
pub fn largo_tcp(s: &SegmentoTcp) -> usize {
    let mut opciones = Vec::with_capacity(40);
    escribir_opciones_tcp(&s.opciones, s.banderas & banderas_tcp::SYN != 0, &mut opciones);
    20 + opciones.len().min(40) + s.carga.len()
}
