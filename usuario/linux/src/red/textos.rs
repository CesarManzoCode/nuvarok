//! Los textos de `/proc/net` y `/etc/resolv.conf`.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Write;

use ::red::protocolo::estado_vecino_red;
use ::red::trama::DirIp;
use ::red::trama6::texto_ip6;

use crate::procesos::espacios::EspacioRed;

use super::interfaces::{self, IFF_LOWER_UP, IFF_UP, mascara};
use super::{Fila, FilaUnix, cliente, filas};

/// Los bytes de la dirección de `d`, visto desde un socket de IPv6 si `v6`.
pub(super) fn bytes_de(v6: bool, d: &::red::DirSocket) -> [u8; 16] {
    match d.ip {
        DirIp::V4(a) if v6 && a != [0; 4] => ::red::trama6::mapear_v4(&a),
        DirIp::V4(a) => {
            let mut v = [0; 16];
            v[..4].copy_from_slice(&a);
            v
        }
        DirIp::V6(a) => a,
    }
}

/// Una dirección como la escribe `/proc/net`: palabras de 32 bits tal como
/// están en memoria.
fn hex_ip(v6: bool, d: &::red::DirSocket) -> String {
    let bytes = bytes_de(v6, d);
    let mut t = String::new();
    for p in bytes.chunks_exact(4).take(if v6 { 4 } else { 1 }) {
        let _ = write!(t, "{:08X}", u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
    }
    format!("{}:{:04X}", t, d.puerto)
}

fn sockets(red: Option<&Arc<EspacioRed>>, v6: bool, tcp: bool) -> String {
    let mut t = String::from(if tcp {
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
    } else {
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops\n"
    });
    let nada = ::red::DirSocket::cualquiera();
    let mut n = 0;
    for f in filas(red) {
        let (local, remoto, estado, tx, rx, uid, inodo) = match f {
            Fila::Tcp { v6: f6, local, remoto, estado, tx, rx, uid, inodo, .. } if tcp && f6 == v6 => {
                (local, remoto, estado, tx, rx, uid, inodo)
            }
            Fila::Udp { v6: f6, local, remoto, rx, uid, inodo, .. } if !tcp && f6 == v6 => {
                (local, remoto, if remoto.is_some() { 1 } else { 7 }, 0, rx, uid, inodo)
            }
            _ => continue,
        };
        let _ = write!(
            t,
            "{:4}: {} {} {:02X} {:08X}:{:08X} 00:00000000 00000000 {:5} {:8} {}",
            n,
            hex_ip(v6, &local),
            hex_ip(v6, &remoto.unwrap_or(nada)),
            estado,
            tx,
            rx,
            uid,
            0,
            inodo
        );
        t.push_str(if tcp { " 1 0000000000000000 100 0 0 10 0\n" } else { " 2 0000000000000000 0\n" });
        n += 1;
    }
    t
}

fn dev(red: Option<&Arc<EspacioRed>>) -> String {
    let mut t = String::from(
        "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n",
    );
    for i in interfaces::foto_en(red) {
        let _ = writeln!(
            t,
            "{:>6}: {:7} {:7} {:4} {:4}    0     0          0         0 {:8} {:7} {:4} {:4}    0     0       0          0",
            i.nombre, i.rx[1], i.rx[0], i.rx[2], i.rx[3], i.tx[1], i.tx[0], i.tx[2], i.tx[3]
        );
    }
    t
}

fn nombre_de(lista: &[interfaces::Interfaz], indice: u32) -> &str {
    lista.iter().find(|i| i.indice == indice).map_or("*", |i| i.nombre.as_str())
}

fn ruta4(red: Option<&Arc<EspacioRed>>) -> String {
    let lista = interfaces::foto_en(red);
    let mut t = String::from("Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n");
    let palabra = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    for r in interfaces::rutas_en(red).iter().filter(|r| !r.v6) {
        // RTF_UP | RTF_GATEWAY.
        let banderas = 1 | if r.puerta.is_some() { 2 } else { 0 };
        let _ = writeln!(
            t,
            "{}\t{:08X}\t{:08X}\t{:04X}\t0\t0\t{}\t{:08X}\t0\t0\t0",
            nombre_de(&lista, r.indice),
            palabra(&r.destino),
            r.puerta.map_or(0, |p| palabra(&p)),
            banderas,
            r.metrica,
            palabra(&mascara(r.prefijo))
        );
    }
    t
}

fn hexadecimal(b: &[u8]) -> String {
    let mut t = String::new();
    for x in b {
        let _ = write!(t, "{:02x}", x);
    }
    t
}

fn ruta6(red: Option<&Arc<EspacioRed>>) -> String {
    let lista = interfaces::foto_en(red);
    let mut t = String::new();
    for r in interfaces::rutas_en(red).iter().filter(|r| r.v6) {
        let banderas = 1 | if r.puerta.is_some() { 2 } else { 0 };
        let _ = writeln!(
            t,
            "{} {:02x} {} 00 {} {:08x} 00000000 00000000 {:08x} {:>8}",
            hexadecimal(&r.destino),
            r.prefijo,
            "0".repeat(32),
            hexadecimal(&r.puerta.unwrap_or([0; 16])),
            r.metrica,
            banderas,
            nombre_de(&lista, r.indice)
        );
    }
    t
}

fn if_inet6(red: Option<&Arc<EspacioRed>>) -> String {
    let mut t = String::new();
    for i in interfaces::foto_en(red) {
        for d in i.direcciones.iter().filter(|d| d.v6) {
            // El ámbito con los números de `ipv6_addr_type`.
            let ambito = match d.ambito {
                interfaces::MAQUINA => 0x10,
                interfaces::ENLACE => 0x20,
                _ => 0,
            };
            let _ = writeln!(
                t,
                "{} {:02x} {:02x} {:02x} {:02x} {:>8}",
                hexadecimal(&d.ip),
                i.indice,
                d.prefijo,
                ambito,
                d.banderas & 0xff,
                i.nombre
            );
        }
    }
    t
}

fn arp(red: Option<&Arc<EspacioRed>>) -> String {
    let lista = interfaces::foto_en(red);
    let mut t = String::from("IP address       HW type     Flags       HW address            Mask     Device\n");
    let vecinos = cliente().filter(|_| red.is_none()).and_then(|c| c.vecinos().ok()).unwrap_or_default();
    for v in vecinos.iter().filter(|v| v.familia == ::red::protocolo::familia::IPV4) {
        let ip = format!("{}.{}.{}.{}", v.direccion[0], v.direccion[1], v.direccion[2], v.direccion[3]);
        let banderas = if v.estado == estado_vecino_red::INCOMPLETO { 0 } else { 2 };
        let _ = writeln!(
            t,
            "{:<16} 0x1         0x{:<10x}{}     *        {}",
            ip,
            banderas,
            ::red::cliente::texto_mac(&v.mac),
            nombre_de(&lista, interfaces::indice_de(v.interfaz))
        );
    }
    t
}

fn unix(red: Option<&Arc<EspacioRed>>) -> String {
    let mut t = String::from("Num       RefCount Protocol Flags    Type St Inode Path\n");
    for f in filas(red) {
        let Fila::Unix(FilaUnix { tipo, escuchando, conectado, ruta, inodo, .. }) = f else { continue };
        let ruta = match ruta.split_first() {
            // Los abstractos se muestran con `@`.
            Some((0, resto)) => format!(" @{}", String::from_utf8_lossy(resto)),
            Some(_) => format!(" {}", String::from_utf8_lossy(&ruta)),
            None => String::new(),
        };
        let _ = writeln!(
            t,
            "0000000000000000: 00000002 00000000 {:08X} {:04X} {:02X} {:5}{}",
            if escuchando { 0x10000 } else { 0 },
            tipo,
            if conectado { 3 } else { 1 },
            inodo,
            ruta
        );
    }
    t
}

fn netlink(red: Option<&Arc<EspacioRed>>) -> String {
    let mut t = String::from("sk               Eth Pid        Groups   Rmem     Wmem     Dump  Locks    Drops    Inode\n");
    for f in filas(red) {
        let Fila::Netlink { protocolo, puerto, grupos, rx, inodo } = f else { continue };
        let _ = writeln!(
            t,
            "0000000000000000 {:<3} {:<10} {:08x} {:<8} 0        0     2        0        {}",
            protocolo, puerto, grupos as u32, rx, inodo
        );
    }
    t
}

fn sockstat(red: Option<&Arc<EspacioRed>>) -> String {
    let (mut todos, mut tcp, mut udp) = (0, 0, 0);
    for f in filas(red) {
        todos += 1;
        match f {
            Fila::Tcp { .. } => tcp += 1,
            Fila::Udp { .. } => udp += 1,
            _ => {}
        }
    }
    format!(
        "sockets: used {todos}\nTCP: inuse {tcp} orphan 0 tw 0 alloc {tcp} mem 0\nUDP: inuse {udp} mem 0\nUDPLITE: inuse 0\nRAW: inuse 0\nFRAG: inuse 0 memory 0\n"
    )
}

fn protocols() -> String {
    String::from(
        "protocol  size sockets  memory press maxhdr  slab module     cl co di ac io in de sh ss gs se re sp bi br ha uh gp em\n\
         TCPv6     2432      0       0   no     320   yes  kernel      y  y  y  y  y  y  y  y  y  y  y  y  n  y  y  y  y  y  y\n\
         UDPv6     1344      0       0   no       0   yes  kernel      y  y  y  n  y  y  y  y  y  y  y  y  n  y  y  y  y  y  n\n\
         UNIX      1024      0      -1   NI       0   yes  kernel      y  y  y  y  n  n  n  n  n  n  n  n  n  n  n  n  n  n  n\n\
         UDP       1152      0       0   no       0   yes  kernel      y  y  y  n  y  y  y  y  y  y  y  y  n  y  y  y  y  y  n\n\
         TCP       2240      0       0   no     320   yes  kernel      y  y  y  y  y  y  y  y  y  y  y  y  n  y  y  y  y  y  y\n\
         NETLINK   1096      0      -1   NI       0   no   kernel      n  n  n  n  n  n  n  n  n  n  n  n  n  n  n  n  n  n  n\n",
    )
}

/// El servicio no lleva los contadores de SNMP: los renglones están, en cero.
fn snmp() -> String {
    let grupos: [(&str, &str); 4] = [
        ("Ip", "Forwarding DefaultTTL InReceives InHdrErrors InAddrErrors ForwDatagrams InUnknownProtos InDiscards InDelivers OutRequests OutDiscards OutNoRoutes"),
        ("Icmp", "InMsgs InErrors InCsumErrors OutMsgs OutErrors"),
        ("Tcp", "RtoAlgorithm RtoMin RtoMax MaxConn ActiveOpens PassiveOpens AttemptFails EstabResets CurrEstab InSegs OutSegs RetransSegs InErrs OutRsts InCsumErrors"),
        ("Udp", "InDatagrams NoPorts InErrors OutDatagrams RcvbufErrors SndbufErrors InCsumErrors IgnoredMulti"),
    ];
    let mut t = String::new();
    for (nombre, campos) in grupos {
        let _ = writeln!(t, "{nombre}: {campos}");
        let _ = write!(t, "{nombre}:");
        for c in campos.split(' ') {
            let v = match c {
                "Forwarding" => 2,
                "DefaultTTL" => 64,
                "RtoAlgorithm" => 1,
                "RtoMin" => 200,
                "RtoMax" => 120_000,
                "MaxConn" => -1,
                _ => 0,
            };
            let _ = write!(t, " {v}");
        }
        t.push('\n');
    }
    t
}

/// Texto de `/proc/net/<nombre>` (`dev`, `route`, `tcp`, `unix`…) en el espacio
/// de red `red`.
pub fn proc_net(red: Option<&Arc<EspacioRed>>, nombre: &str) -> Option<String> {
    Some(match nombre {
        "dev" => dev(red),
        "route" => ruta4(red),
        "ipv6_route" => ruta6(red),
        "if_inet6" => if_inet6(red),
        "tcp" => sockets(red, false, true),
        "tcp6" => sockets(red, true, true),
        "udp" => sockets(red, false, false),
        "udp6" => sockets(red, true, false),
        "unix" => unix(red),
        "arp" => arp(red),
        "protocols" => protocols(),
        "snmp" => snmp(),
        "sockstat" => sockstat(red),
        "netlink" => netlink(red),
        "packet" => String::from("sk       RefCnt Type Proto  Iface R Rmem   User   Inode\n"),
        _ => return atributo_de(red, nombre.strip_prefix("sys/")?),
    })
}

/// `<interfaz>/<atributo>`: el texto de `/sys/class/net/<interfaz>/<atributo>`.
/// La velocidad del enlace no se sabe y no se da.
fn atributo_de(red: Option<&Arc<EspacioRed>>, ruta: &str) -> Option<String> {
    let (interfaz, atributo) = ruta.split_once('/')?;
    let i = interfaces::foto_en(red).into_iter().find(|i| i.nombre == interfaz)?;
    let enlace = i.banderas & IFF_LOWER_UP != 0;
    let mac = |m: [u8; 6]| format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\n", m[0], m[1], m[2], m[3], m[4], m[5]);
    Some(match atributo {
        "address" => mac(i.mac),
        "addr_len" => String::from("6\n"),
        "broadcast" => mac(if i.bucle { [0; 6] } else { [0xff; 6] }),
        "carrier" if i.banderas & IFF_UP != 0 => format!("{}\n", u8::from(enlace)),
        "flags" => format!("0x{:x}\n", i.banderas & 0xffff),
        "ifindex" | "iflink" => format!("{}\n", i.indice),
        "mtu" => format!("{}\n", i.mtu),
        "operstate" => String::from(if i.bucle { "unknown\n" } else if enlace { "up\n" } else { "down\n" }),
        // `ARPHRD_LOOPBACK` y `ARPHRD_ETHER`.
        "type" => String::from(if i.bucle { "772\n" } else { "1\n" }),
        _ => return None,
    })
}

/// `/etc/resolv.conf` con los servidores que `red` conoce.
pub fn resolv_conf() -> String {
    let mut t = String::new();
    let Some(c) = cliente() else { return t };
    let lista = interfaces::foto();
    for d in c.dns_ip().unwrap_or_default() {
        if d.familia == ::red::protocolo::familia::IPV4 {
            let _ = writeln!(t, "nameserver {}.{}.{}.{}", d.direccion[0], d.direccion[1], d.direccion[2], d.direccion[3]);
        } else if d.direccion[0] == 0xfe && d.direccion[1] & 0xc0 == 0x80 {
            let _ = writeln!(t, "nameserver {}%{}", texto_ip6(&d.direccion), nombre_de(&lista, interfaces::indice_de(d.interfaz)));
        } else {
            let _ = writeln!(t, "nameserver {}", texto_ip6(&d.direccion));
        }
    }
    let dominios = c.dominios().unwrap_or_default();
    if !dominios.is_empty() {
        t.push_str("search");
        for d in &dominios {
            let _ = write!(t, " {}", d.nombre_texto());
        }
        t.push('\n');
    }
    // Sin interfaces de verdad no hay a quién preguntar.
    if !lista.iter().any(|i| !i.bucle && i.banderas & IFF_UP != 0) {
        t.clear();
    }
    t
}
