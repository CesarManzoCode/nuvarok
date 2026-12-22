//! Pruebas del reenvío de paquetes entre interfaces y del secreto de los identificadores de IPv6 (parte
//! de las pruebas de IPv6; cada interfaz simulada tiene su propio «otro lado»):
//!
//! - **Apagado por omisión**: un paquete que no va a la máquina no se reenvía ni se contesta con error.
//! - **Reenvío de IPv4** (RFC 1812): entre la interfaz del DHCP simulado y una de MTU 600 con dirección fija:
//!   el TTL baja en uno y la suma de la cabecera sigue bien; un TTL de 1 da «tiempo excedido» citando el
//!   paquete; con «no fragmentar» y un MTU menor, «fragmentación necesaria» con el MTU; sin esa bandera
//!   se parte en fragmentos que se vuelven a unir al original; lo que volvería por la misma interfaz se
//!   descarta; y de una interfaz a la otra y de vuelta por la ruta conectada.
//! - **Reenvío de IPv6** (RFC 8200 y 4443): el límite de saltos baja en uno; con 1, «tiempo excedido»; lo que
//!   no cabe en el MTU de la salida da «paquete demasiado grande» con el MTU (un router no fragmenta); por
//!   la misma interfaz se descarta.
//! - **Quién lo enciende**: solo la conexión con la que arrancó el servicio; otra conexión lo puede leer y no
//!   fijar.
//! - **Secreto de RFC 7217**: quien arranca el servicio lo pide y lo entrega; con el mismo secreto la dirección
//!   de enlace local es la misma, con otro cambia, y otra conexión no lo puede ni leer ni fijar. Nada de esto
//!   toca ningún disco: el secreto lo guarda quien arranca el servicio donde quiera.
//!
//! Lo que sale por las interfaces simuladas no llega a la red real.

use super::*;

use red::trama::{construir_ipv4_fragmento, leer_udp};

const MAC_4B: Mac = [0x02, 0x4e, 0x56, 0x00, 0x07, 0x01];
const MAC_H4: Mac = [0x02, 0x4e, 0x56, 0x00, 0x07, 0x09];
/// Una máquina de la red de la interfaz del DHCP simulado (10.77.0.0/24).
const MAC_H4A: Mac = [0x02, 0x4e, 0x56, 0x00, 0x07, 0x77];
const IP_4B: Ip4 = [10, 88, 0, 1];
const IP_H4: Ip4 = [10, 88, 0, 9];
const IP_H4A: Ip4 = [10, 77, 0, 77];
const IP_H4A_MISMA: Ip4 = [10, 77, 0, 99];

const MAC_6B: Mac = [0x02, 0x4e, 0x56, 0x00, 0x07, 0xb6];
const MAC_H6: Mac = [0x02, 0x4e, 0x56, 0x00, 0x07, 0x99];
const PREFIJO6B: Ip6 = ip6([0x2001, 0x0db8, 0x00bb, 0, 0, 0, 0, 0]);
const H6: Ip6 = ip6([0x2001, 0x0db8, 0x00bb, 0, 0, 0, 0, 9]);

const MAC_SECRETO: Mac = [0x02, 0x4e, 0x56, 0x00, 0x07, 0x5e];

// --- IPv4 ---------------------------------------------------------------------------------------------------

struct Ip4Visto {
    eth_destino: Mac,
    origen: Ip4,
    destino: Ip4,
    ttl: u8,
    protocolo: u8,
    id: u16,
    mas: bool,
    desplazamiento: usize,
    total: usize,
    carga: Vec<u8>,
}

fn ip4_visto(t: &[u8]) -> Option<Ip4Visto> {
    let e = leer_ethernet(t).ok()?;
    if e.tipo != tipo_ethernet::IPV4 {
        return None;
    }
    let ip = leer_ipv4(e.carga).ok()?;
    Some(Ip4Visto {
        eth_destino: e.destino,
        origen: ip.origen,
        destino: ip.destino,
        ttl: ip.ttl,
        protocolo: ip.protocolo,
        id: ip.identificacion,
        mas: ip.mas_fragmentos,
        desplazamiento: ip.desplazamiento,
        total: usize::from(u16::from_be_bytes([e.carga[2], e.carga[3]])),
        carga: ip.carga.to_vec(),
    })
}

/// Contesta a una solicitud ARP por `ip` con `mac` (el otro lado de una interfaz).
fn atender_arp(par: &Par, t: &[u8], ip: Ip4, mac: Mac, mac_servicio: Mac) {
    let Some((_, a)) = arp_visto(t) else { return };
    if a.operacion != operacion_arp::SOLICITUD || a.ip_destino != ip {
        return;
    }
    let respuesta = Arp { operacion: operacion_arp::RESPUESTA, mac_origen: mac, ip_origen: ip, mac_destino: mac_servicio, ip_destino: a.ip_origen };
    let _ = par.enviar(&trama_arp(mac_servicio, &respuesta));
}

/// Un paquete UDP de IPv4 (con TTL y la bandera de no fragmentar dados) y el datagrama UDP que lleva.
fn udp4(origen: Ip4, destino: Ip4, ttl: u8, no_fragmentar: bool, datos: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let udp = construir_udp(&origen, &destino, 4000, 5000, datos);
    let paquete = construir_ipv4_fragmento(&origen, &destino, protocolo_ip::UDP, ttl, 0x4242, no_fragmentar, false, 0, &udp);
    (paquete, udp)
}

fn entrar4(par: &Par, mac_origen: Mac, mac_servicio: Mac, paquete: &[u8]) -> Result<(), Falla> {
    par.enviar(&construir_ethernet(&mac_servicio, &mac_origen, tipo_ethernet::IPV4, paquete))
}

/// Lo que sale en `ms` por el par a causa de un paquete a `destino`: el paquete, un ARP que pregunta por
/// ese destino o un ICMP. Lo demás es tráfico de fondo del servicio y de las pruebas anteriores.
fn rastros4(par: &Par, ms: u64, destino: Ip4) -> usize {
    par.reunir(ms, |_| false)
        .iter()
        .filter(|t| {
            arp_visto(t).is_some_and(|(_, a)| a.ip_destino == destino)
                || ip4_visto(t).is_some_and(|v| v.destino == destino || v.protocolo == protocolo_ip::ICMP)
        })
        .count()
}

fn sin_derechos<T>(x: Result<T, ErrorRed>) -> bool {
    matches!(x, Err(ErrorRed::Sistema(Error::SinDerechos)))
}

pub fn reenvio4(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let a = prueba_par_ipv4(p)?;
    // La segunda interfaz: MTU 600 y dirección fija sin puerta de enlace.
    let ext = r(p.cliente.registrar_externa("reenvio4", MAC_4B, 600), "red: REGISTRAR (reenvío)")?;
    let id_b = ext.id();
    let b = Par { ext, id: id_b };
    r(b.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    let fija = ConfigFija { direccion: IP_4B, mascara: MASCARA, puerta: [0; 4], dns: [[0; 4]; 3] };
    r(p.cliente.fijar(id_b, &fija), "red: FIJAR (reenvío)")?;
    esperar_info(&p.cliente, "reenvio4", 3000, "la dirección fija de la segunda interfaz", |x| x.direccion == IP_4B)?;
    a.anunciarse_v4()?;
    b.vaciar();
    let inicial = r(p.cliente.reenvio(), "red: REENVIO")?;
    exigir(inicial.ipv4 == 0 && inicial.ipv6 == 0, || "el reenvío debe estar apagado por omisión".into())?;

    // Apagado: ni se reenvía ni se contesta.
    let (paquete, _) = udp4(IP_PAR, IP_H4, 5, false, b"apagado");
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    let en_b = rastros4(&b, 800, IP_H4);
    let en_a: Vec<Vec<u8>> = a.reunir(200, |_| false);
    exigir(en_b == 0 && !en_a.iter().any(|t| icmp_visto(t).is_some()), || {
        format!("con el reenvío apagado salieron {} tramas por la otra interfaz o un ICMP por la de entrada", en_b)
    })?;
    detalle.push(String::from("apagado por omisión: el paquete no sale por la otra interfaz y nadie contesta un error"));

    // Encendido (solo IPv4).
    let info = r(p.cliente.fijar_reenvio(true, false), "red: REENVIO (encender IPv4)")?;
    exigir(info.ipv4 == 1 && info.ipv6 == 0, || format!("tras encenderlo dice IPv4 {} e IPv6 {}", info.ipv4, info.ipv6))?;
    let antes = info;

    // De A a B: el TTL baja en uno y lo demás queda igual.
    let (paquete, udp) = udp4(IP_PAR, IP_H4, 5, false, b"por el router");
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    let v = b.esperar(4000, "el paquete reenviado por la otra interfaz", |t| {
        atender_arp(&b, t, IP_H4, MAC_H4, MAC_4B);
        ip4_visto(t).filter(|v| v.destino == IP_H4 && v.protocolo == protocolo_ip::UDP)
    })?;
    exigir(v.eth_destino == MAC_H4 && v.origen == IP_PAR && v.ttl == 4 && v.id == 0x4242, || {
        format!("el paquete reenviado va a {} de {} con TTL {} e id {:#x}", texto_mac(&v.eth_destino), texto_ip(&v.origen), v.ttl, v.id)
    })?;
    exigir(v.carga == udp && leer_udp(&v.origen, &v.destino, &v.carga).is_ok(), || "la carga del paquete reenviado cambió".into())?;
    detalle.push(format!("reenviado de {} a {}: TTL 5 → {}, suma de cabecera y de UDP válidas", texto_ip(&IP_PAR), texto_ip(&IP_H4), v.ttl));

    // De B a A por la ruta conectada de la red del DHCP.
    let (paquete, udp) = udp4(IP_H4, IP_H4A, 9, false, b"de vuelta");
    entrar4(&b, MAC_H4, MAC_4B, &paquete)?;
    let v = a.esperar(4000, "el paquete reenviado por la interfaz del DHCP", |t| {
        atender_arp(a, t, IP_H4A, MAC_H4A, MAC_PROPIA);
        ip4_visto(t).filter(|v| v.destino == IP_H4A && v.protocolo == protocolo_ip::UDP)
    })?;
    exigir(v.eth_destino == MAC_H4A && v.ttl == 8 && v.carga == udp, || format!("el paquete de vuelta va a {} con TTL {}", texto_mac(&v.eth_destino), v.ttl))?;
    detalle.push(String::from("y de vuelta por la ruta conectada: TTL 9 → 8"));

    // TTL 1: tiempo excedido a quien lo mandó, citando el paquete, y no sale por la otra interfaz.
    b.vaciar();
    let (paquete, _) = udp4(IP_PAR, IP_H4, 1, false, b"se acaba");
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    let e = a.esperar(4000, "el ICMP de tiempo excedido", |t| {
        atender_arp(a, t, IP_PAR, MAC_PAR, MAC_PROPIA);
        icmp_visto(t).filter(|e| e.tipo == tipo_icmp::TIEMPO_EXCEDIDO)
    })?;
    exigir(e.ip_destino == IP_PAR && e.ip_origen == IP_OFRECIDA && e.carga.len() >= 28 && e.carga[0] == 0x45 && e.carga[16..20] == IP_H4, || {
        format!("el tiempo excedido va de {} a {} y cita {} bytes", texto_ip(&e.ip_origen), texto_ip(&e.ip_destino), e.carga.len())
    })?;
    exigir(rastros4(&b, 500, IP_H4) == 0, || "un paquete con TTL 1 salió por la otra interfaz".into())?;
    detalle.push(String::from("TTL 1: «tiempo excedido» a quien lo mandó, con la cabecera y 8 bytes del paquete, y no sale"));

    // No cabe en el MTU de la salida: con «no fragmentar», «fragmentación necesaria» con el MTU.
    let grande = vec![0x5au8; 800];
    let (paquete, _) = udp4(IP_PAR, IP_H4, 5, true, &grande);
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    let e = a.esperar(4000, "el ICMP de fragmentación necesaria", |t| {
        atender_arp(a, t, IP_PAR, MAC_PAR, MAC_PROPIA);
        icmp_visto(t).filter(|e| e.tipo == tipo_icmp::DESTINO_INALCANZABLE && e.resto[..2] == [0, 0])
    })?;
    exigir(e.resto[2..] == 600u16.to_be_bytes() && e.ip_destino == IP_PAR, || format!("el ICMP dice el MTU {:?}", &e.resto[2..]))?;
    detalle.push(String::from("«no fragmentar» con 828 bytes y MTU 600: «fragmentación necesaria» con el MTU 600"));

    // Sin la bandera, se parte en fragmentos que se unen al original.
    b.vaciar();
    let (paquete, udp) = udp4(IP_PAR, IP_H4, 5, false, &grande);
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    let mut trozos: Vec<Ip4Visto> = Vec::new();
    while trozos.last().is_none_or(|t| t.mas) {
        let t = b.esperar(4000, "un fragmento del paquete grande", |t| {
            atender_arp(&b, t, IP_H4, MAC_H4, MAC_4B);
            ip4_visto(t).filter(|v| v.destino == IP_H4 && v.protocolo == protocolo_ip::UDP)
        })?;
        trozos.push(t);
        exigir(trozos.len() <= 4, || "el paquete se partió en más de 4 fragmentos".into())?;
    }
    exigir(trozos.len() == 2 && trozos.iter().all(|t| t.total <= 600 && t.id == 0x4242 && t.ttl == 4 && t.desplazamiento % 8 == 0), || {
        format!("salieron {} fragmentos con tamaños {:?}", trozos.len(), trozos.iter().map(|t| t.total).collect::<Vec<_>>())
    })?;
    let mut armado = vec![0u8; udp.len()];
    for t in &trozos {
        let fin = t.desplazamiento + t.carga.len();
        exigir(fin <= armado.len(), || "un fragmento se sale del datagrama".into())?;
        armado[t.desplazamiento..fin].copy_from_slice(&t.carga);
    }
    exigir(armado == udp, || "los fragmentos no vuelven a formar el datagrama original".into())?;
    detalle.push(format!("sin «no fragmentar» se partió en {} fragmentos ({} y {} bytes) y se unen al original", trozos.len(), trozos[0].total, trozos[1].total));

    // Lo que volvería por la misma interfaz se descarta.
    let descartados = r(p.cliente.reenvio(), "red: REENVIO")?.descartados4;
    a.vaciar();
    b.vaciar();
    let (paquete, _) = udp4(IP_PAR, IP_H4A_MISMA, 5, false, b"mismo lado");
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    let salieron = rastros4(a, 600, IP_H4A_MISMA) + rastros4(&b, 100, IP_H4A_MISMA);
    let despues = r(p.cliente.reenvio(), "red: REENVIO")?;
    exigir(salieron == 0 && despues.descartados4 > descartados, || {
        format!("un paquete que volvía por la misma interfaz dejó {} tramas y {} descartes más", salieron, despues.descartados4 - descartados)
    })?;
    exigir(despues.reenviados4 >= antes.reenviados4 + 4 && despues.ipv4 == 1, || format!("los reenviados son {} y eran {}", despues.reenviados4, antes.reenviados4))?;
    detalle.push(format!("por la misma interfaz se descarta; contadores: {} reenviados, {} descartados", despues.reenviados4, despues.descartados4));

    // Solo la conexión inicial lo enciende o lo apaga.
    let otra = r(p.cliente.conectar(), "red: CONECTAR")?;
    exigir(sin_derechos(otra.fijar_reenvio(true, true)), || "otra conexión pudo fijar el reenvío".into())?;
    exigir(r(otra.reenvio(), "red: REENVIO (otra conexión)")?.ipv4 == 1, || "otra conexión no pudo leer el reenvío".into())?;
    r(p.cliente.fijar_reenvio(false, false), "red: REENVIO (apagar)")?;
    a.vaciar();
    b.vaciar();
    let (paquete, _) = udp4(IP_PAR, IP_H4, 5, false, b"otra vez apagado");
    entrar4(a, MAC_PAR, MAC_PROPIA, &paquete)?;
    exigir(rastros4(&b, 700, IP_H4) == 0, || "apagado otra vez, el paquete siguió saliendo".into())?;
    detalle.push(String::from("otra conexión lo puede leer y no fijar (sin derechos); apagado, deja de reenviar"));
    Ok(dice(
        "encendió el reenvío de IPv4 entre la interfaz del DHCP y otra de MTU 600, mandó paquetes y miró lo que sale",
        "baja el TTL, contesta tiempo excedido y fragmentación necesaria, fragmenta sin «no fragmentar», descarta lo que vuelve por la misma interfaz y solo la conexión inicial lo cambia",
    ))
}

// --- IPv6 ---------------------------------------------------------------------------------------------------

/// El anuncio que da a la segunda interfaz su prefijo (sin ser router por defecto).
fn anuncio_prefijo_b() -> Vec<u8> {
    let (prefijo, _) = anuncio_normal();
    let ra = Anuncio { flags: 0, vida_router: 0, prefijos: &[InfoPrefijo { prefijo: PREFIJO6B, ..prefijo }], mtu: None, rdnss: None, ruta: None };
    trama_ra(mac_de_grupo(&TODOS_NODOS), &TODOS_NODOS, &ra)
}

/// Un paquete UDP de IPv6 de `REMOTO6` a `H6` que entra por la interfaz de las pruebas de SLAAC.
fn entrar6(e: &Esc6, limite: u8, origen: &Ip6, datos: &[u8]) -> Result<Vec<u8>, Falla> {
    let udp = construir_udp6(origen, &H6, 5000, 6000, datos);
    e.par.enviar(&trama6(MAC_ROUTER6, e.mac, origen, &H6, limite, proto6::UDP, &udp))?;
    Ok(udp)
}

/// Si el otro lado de la segunda interfaz vio algo del paquete que debía reenviarse (un datagrama a `H6` o
/// una solicitud de vecino por él).
fn vio_h6(t: &[u8]) -> bool {
    udp6_visto(t).is_some_and(|u| u.v.destino == H6) || icmp6_visto(t).is_some_and(|m| m.tipo == tipo_icmp6::SOLICITUD_VECINO && objetivo_nd(&m.carga) == Some(H6))
}

pub fn reenvio6(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    let (global, temporal) = (e.global()?, e.temporal()?);
    // La segunda interfaz: MTU 1280 y un prefijo anunciado.
    let ext = r(p.cliente.registrar_externa("reenvio6b", MAC_6B, 1280), "red: REGISTRAR (reenvío IPv6)")?;
    let id_b = ext.id();
    let b = Par { ext, id: id_b };
    r(b.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    esperar_direcciones(p, id_b, 7000, "la dirección de enlace local de la segunda interfaz", |d| {
        d.iter().any(|x| x.origen == origen_direccion6::ENLACE_LOCAL && x.estado == estado_direccion6::PREFERIDA)
    })?;
    b.enviar(&anuncio_prefijo_b())?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(4000));
    loop {
        let rutas = r(p.cliente.rutas6(), "red: RUTAS6")?;
        if rutas.iter().any(|x| x.interfaz == id_b && x.destino == PREFIJO6B && x.largo == 64) {
            break;
        }
        if limite.vencido() {
            return Err(Falla::texto("la segunda interfaz no recibió la ruta de su prefijo"));
        }
        hilo::dormir(Duracion::desde_ms(20));
    }
    let vecinos_b = [Vecino { ip: H6, mac: MAC_H6, router: false }];
    b.vaciar();

    // Apagado: el paquete no se reenvía ni se contesta.
    entrar6(e, 7, &REMOTO6, b"apagado")?;
    let en_b = b.reunir(900, |_| false);
    let en_a = e.par.reunir(200, |_| false);
    exigir(!en_b.iter().any(|t| vio_h6(t)) && !en_a.iter().filter_map(|t| icmp6_visto(t)).any(|m| m.v.destino == REMOTO6), || {
        "con el reenvío apagado el paquete salió por la otra interfaz o se contestó un error".into()
    })?;
    detalle.push(String::from("apagado por omisión: el paquete de IPv6 no sale y nadie contesta un error"));

    let info = r(p.cliente.fijar_reenvio(false, true), "red: REENVIO (encender IPv6)")?;
    exigir(info.ipv4 == 0 && info.ipv6 == 1, || format!("tras encenderlo dice IPv4 {} e IPv6 {}", info.ipv4, info.ipv6))?;

    // El límite de saltos baja en uno.
    let udp = entrar6(e, 7, &REMOTO6, b"por el router6")?;
    let v = b.esperar_con_nd(MAC_6B, &vecinos_b, 5000, "el paquete de IPv6 reenviado", |t| udp6_visto(t).filter(|u| u.v.destino == H6 && u.puerto_destino == 6000))?;
    exigir(v.v.eth_destino == MAC_H6 && v.v.limite == 6 && v.v.origen == REMOTO6 && v.datos == b"por el router6".to_vec(), || {
        format!("el paquete reenviado va a {} con límite {} y datos de {} bytes", texto_mac(&v.v.eth_destino), v.v.limite, v.datos.len())
    })?;
    let _ = udp;
    detalle.push(format!("reenviado a {}: límite 7 → {}, con el vecino resuelto por la segunda interfaz", texto_ip6(&H6), v.v.limite));

    // Límite 1: «tiempo excedido» a quien lo mandó.
    entrar6(e, 1, &REMOTO6, b"se acaba")?;
    let m = e.esperar(4000, "el ICMPv6 de tiempo excedido", |t| icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::TIEMPO_EXCEDIDO && m.v.destino == REMOTO6))?;
    exigir(m.codigo == 0 && (m.v.origen == global || m.v.origen == temporal) && m.carga.len() >= 40 && m.carga[0] >> 4 == 6 && m.carga[24..40] == H6, || {
        format!("el tiempo excedido va de {} con código {} y cita {} bytes", texto_ip6(&m.v.origen), m.codigo, m.carga.len())
    })?;
    detalle.push(String::from("límite de saltos 1: «tiempo excedido» con el paquete citado, desde una dirección propia"));

    // Un router no fragmenta: «paquete demasiado grande» con el MTU de la salida.
    let grande = vec![0x6bu8; 1300];
    entrar6(e, 7, &REMOTO6, &grande)?;
    let m = e.esperar(4000, "el ICMPv6 de paquete demasiado grande", |t| icmp6_visto(t).filter(|m| m.tipo == tipo_icmp6::PAQUETE_GRANDE && m.v.destino == REMOTO6))?;
    exigir(u32::from_be_bytes(m.resto) == 1280, || format!("el paquete demasiado grande dice el MTU {}", u32::from_be_bytes(m.resto)))?;
    exigir(!b.reunir(300, |_| false).iter().any(|t| udp6_visto(t).is_some_and(|u| u.v.destino == H6 && u.datos.len() > 1000)), || "salió el paquete grande o un fragmento suyo".into())?;
    detalle.push(String::from("1348 bytes y MTU 1280: «paquete demasiado grande» con el MTU 1280, sin fragmentar"));

    // Por la misma interfaz se descarta.
    let descartados = r(p.cliente.reenvio(), "red: REENVIO")?.descartados6;
    e.par.vaciar();
    let udp_misma = construir_udp6(&REMOTO6, &AUSENTE6, 5000, 6000, b"mismo lado");
    e.par.enviar(&trama6(MAC_ROUTER6, e.mac, &REMOTO6, &AUSENTE6, 7, proto6::UDP, &udp_misma))?;
    let salieron = e.par.reunir(700, |_| false).iter().filter_map(|t| icmp6_visto(t)).filter(|m| m.v.destino == REMOTO6 || objetivo_nd(&m.carga) == Some(AUSENTE6)).count();
    let despues = r(p.cliente.reenvio(), "red: REENVIO")?;
    exigir(salieron == 0 && despues.descartados6 > descartados && despues.reenviados6 >= 1, || {
        format!("un paquete que volvía por la misma interfaz dejó {} mensajes; reenviados {}, descartados {}", salieron, despues.reenviados6, despues.descartados6)
    })?;
    detalle.push(format!("por la misma interfaz se descarta; contadores: {} reenviados, {} descartados", despues.reenviados6, despues.descartados6));

    // Una conexión que no es la inicial no puede encenderlo.
    let otra = r(p.cliente.conectar(), "red: CONECTAR")?;
    exigir(sin_derechos(otra.fijar_reenvio(true, true)), || "otra conexión pudo fijar el reenvío".into())?;
    r(p.cliente.fijar_reenvio(false, false), "red: REENVIO (apagar)")?;
    b.vaciar();
    entrar6(e, 7, &REMOTO6, b"otra vez apagado")?;
    exigir(!b.reunir(900, |_| false).iter().any(|t| vio_h6(t)), || "apagado otra vez, el paquete de IPv6 siguió saliendo".into())?;
    Ok(dice(
        "encendió el reenvío de IPv6 entre la interfaz de SLAAC y otra de MTU 1280, mandó paquetes y miró lo que sale",
        "baja el límite de saltos, contesta tiempo excedido y paquete demasiado grande, descarta lo que vuelve por la misma interfaz y apagado no reenvía",
    ))
}

// --- Secreto de RFC 7217 ------------------------------------------------------------------------------------

/// La dirección de enlace local de la interfaz cuando ya pasó la prueba de duplicado.
fn enlace_local_lista(p: &Prueba, id: u32, ms: u64, distinta_de: Option<Ip6>) -> Result<Ip6, Falla> {
    let d = esperar_direcciones(p, id, ms, "la dirección de enlace local preferida", |d| {
        d.iter().any(|x| x.origen == origen_direccion6::ENLACE_LOCAL && x.estado == estado_direccion6::PREFERIDA && Some(x.direccion) != distinta_de)
    })?;
    d.iter().find(|x| x.origen == origen_direccion6::ENLACE_LOCAL).map(|x| x.direccion).ok_or_else(|| Falla::texto("no hay dirección de enlace local"))
}

pub fn secreto(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let e = registrar(p, "secreto6", MAC_SECRETO)?;
    r(e.par.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    let ll0 = enlace_local_lista(p, e.id, 8000, None)?;
    let (s0, entregado) = r(p.cliente.secreto6(), "red: SECRETO6")?;
    exigir(!entregado && s0 != [0; 16], || "el secreto del arranque debe haberlo generado el servicio y no ser cero".into())?;
    let (s1, s2) = ([0x11u8; 16], [0x22u8; 16]);

    r(p.cliente.fijar_secreto6(s1), "red: SECRETO6 (fijar el primero)")?;
    let ll1 = enlace_local_lista(p, e.id, 9000, Some(ll0))?;
    exigir(ll1 != ll0 && ll1[..2] == [0xfe, 0x80], || "con otro secreto la dirección de enlace local no cambió".into())?;
    r(p.cliente.fijar_secreto6(s2), "red: SECRETO6 (fijar el segundo)")?;
    let ll2 = enlace_local_lista(p, e.id, 9000, Some(ll1))?;
    exigir(ll2 != ll1 && ll2 != ll0, || "con un tercer secreto la dirección repite una anterior".into())?;
    // El mismo secreto da la misma dirección: se puede guardar entre arranques.
    r(p.cliente.fijar_secreto6(s1), "red: SECRETO6 (volver al primero)")?;
    let otra_vez = enlace_local_lista(p, e.id, 9000, Some(ll2))?;
    exigir(otra_vez == ll1, || format!("con el mismo secreto la dirección fue {} y era {}", texto_ip6(&otra_vez), texto_ip6(&ll1)))?;
    let (leido, entregado) = r(p.cliente.secreto6(), "red: SECRETO6 (pedirlo)")?;
    exigir(leido == s1 && entregado, || "el secreto que se pide no es el que se entregó".into())?;
    detalle.push(format!("secreto del arranque → {}; otro secreto → {}; el primero otra vez → {}", texto_ip6(&ll0), texto_ip6(&ll2), texto_ip6(&otra_vez)));

    // Otra conexión no lo ve ni lo toca.
    let otra = r(p.cliente.conectar(), "red: CONECTAR")?;
    exigir(sin_derechos(otra.secreto6()), || "otra conexión pudo pedir el secreto".into())?;
    exigir(sin_derechos(otra.fijar_secreto6(s2)), || "otra conexión pudo fijar el secreto".into())?;
    hilo::dormir(Duracion::desde_ms(300));
    exigir(direcciones(p, e.id)?.iter().any(|x| x.direccion == ll1), || "el intento de otra conexión cambió la dirección".into())?;
    detalle.push(String::from("otra conexión no puede pedirlo ni fijarlo (sin derechos) y nada cambió"));

    // Se devuelve el del arranque: las direcciones de todas las interfaces vuelven a las de antes.
    r(p.cliente.fijar_secreto6(s0), "red: SECRETO6 (devolver el del arranque)")?;
    let devuelta = enlace_local_lista(p, e.id, 9000, Some(ll1))?;
    exigir(devuelta == ll0, || "con el secreto del arranque no volvió la dirección de enlace local de antes".into())?;
    Ok(dice(
        "pidió el secreto del servicio, entregó tres distintos y miró la dirección de enlace local de una interfaz",
        "el mismo secreto da la misma dirección y otro da otra, y solo la conexión inicial lo pide o lo fija",
    ))
}
