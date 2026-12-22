//! Pruebas de lo que DHCPv6 sumó después de la primera tanda (parte de las pruebas de IPv6; usa sus
//! utilidades y una interfaz externa simulada propia):
//!
//! - **Confirmación rápida (Rapid Commit)**: el `SOLICIT` la ofrece; un servidor que contesta con un
//!   `REPLY` que la lleva da el arrendamiento sin `ADVERTISE` ni `REQUEST`.
//! - **Delegación de prefijo (IA_PD)**: con `PEDIR_PREFIJO` el `SOLICIT` lleva una asociación de prefijos
//!   (sin direcciones si el router no pide M); el prefijo dado sale en `PREFIJOS6` con sus vidas.
//! - **Lista de búsqueda de dominios** (opción 24) y servidores DNS de DHCPv6 en `DOMINIOS` y `DNS_IP`.
//! - **Camino sin confirmación rápida**: si se apaga la oferta, `SOLICIT` → `ADVERTISE` → `REQUEST` →
//!   `REPLY` con direcciones y prefijo a la vez, y el `REQUEST` ya no la ofrece.
//! - **`RELEASE` con reintentos** (RFC 8415 7.6): sin respuesta se manda 4 veces, con esperas que se
//!   duplican (1, 2 y 4 s) y después se da por soltado; con un `REPLY` se detiene, aunque IPv6 ya esté
//!   apagado en la interfaz y la dirección de enlace local ya no exista.
//!
//! Nada de esto toca ningún disco. Lo que sale por la interfaz simulada no llega a la red real.

use super::*;

use red::origen_dominio;
use red::trama6::DHCP6_SERVIDORES;

const MAC_6D: Mac = [0x02, 0x4e, 0x56, 0x00, 0x06, 0x04];
const SERVIDOR_ID: [u8; 10] = [0, 3, 0, 1, 0x02, 0x4e, 0x56, 0x00, 0x06, 0xd2];
/// El prefijo que delega el servidor simulado.
const PREFIJO_PD: Ip6 = ip6([0x2001, 0x0db8, 0x00d0, 0, 0, 0, 0, 0]);
const DOMINIOS6: [&str; 2] = ["pd.nuvarok.prueba", "dhcp6.nuvarok.prueba"];
/// El servidor DNS que da este servidor DHCPv6: uno que ninguna otra interfaz de las pruebas
/// anuncia, porque `DNS_IP` lleva un renglón por servidor (E-132).
const DNS6_PD: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0, 0x0d53]);

/// Un mensaje del servidor simulado a la dirección de enlace local de la interfaz.
fn enviar_dhcp(e: &Esc6, m: &dhcp6::Mensaje) -> Result<(), Falla> {
    let udp = construir_udp6(&ROUTER_LL, &e.ll, dhcp6::PUERTO_SERVIDOR, dhcp6::PUERTO_CLIENTE, &dhcp6::construir(m));
    e.par.enviar(&trama6(MAC_ROUTER6, e.mac, &ROUTER_LL, &e.ll, 64, proto6::UDP, &udp))
}

/// Un mensaje DHCPv6 que el cliente mandó a los servidores.
fn mensaje_visto(t: &[u8]) -> Option<(Udp6Visto, dhcp6::Mensaje)> {
    let u = udp6_visto(t).filter(|u| u.puerto_destino == dhcp6::PUERTO_SERVIDOR && u.puerto_origen == dhcp6::PUERTO_CLIENTE)?;
    let m = dhcp6::leer(&u.datos).ok()?;
    Some((u, m))
}

fn esperar_dhcp(e: &Esc6, ms: u64, que: &str, tipo: u8, filtro: impl Fn(&dhcp6::Mensaje) -> bool) -> Result<(Udp6Visto, dhcp6::Mensaje), Falla> {
    e.par.esperar(ms, que, |t| mensaje_visto(t).filter(|(_, m)| m.tipo == tipo && filtro(m)))
}

/// Cuántos mensajes de ese tipo hay entre las tramas.
fn contar_tipo(tramas: &[Vec<u8>], tipo: u8) -> usize {
    tramas.iter().filter_map(|t| mensaje_visto(t)).filter(|(_, m)| m.tipo == tipo).count()
}

/// Espera hasta `ms` a que los prefijos delegados de la interfaz cumplan la condición.
fn esperar_prefijos(
    p: &Prueba,
    id: u32,
    ms: u64,
    que: &str,
    mut cumple: impl FnMut(&[red::EntradaPrefijo6]) -> bool,
) -> Result<Vec<red::EntradaPrefijo6>, Falla> {
    let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
    loop {
        let l = r(p.cliente.prefijos6(id), "red: PREFIJOS6")?;
        if cumple(&l) {
            return Ok(l);
        }
        if limite.vencido() {
            let texto: Vec<String> = l.iter().map(|x| format!("{}/{}", texto_ip6(&x.prefijo), x.largo)).collect();
            return Err(Falla::texto(format!("en {} ms no se logró {}; los prefijos son: {}", ms, que, texto.join(", "))));
        }
        hilo::dormir(Duracion::desde_ms(20));
    }
}

fn dominios_de(p: &Prueba, id: u32, origen: u8) -> Result<Vec<String>, Falla> {
    let l = r(p.cliente.dominios(), "red: DOMINIOS")?;
    Ok(l.iter().filter(|d| d.interfaz == id && d.origen == origen).map(|d| d.nombre_texto()).collect())
}

pub fn rapid_commit_y_prefijo(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let mut e = registrar(p, "prueba6d", MAC_6D)?;
    r(e.par.ext.informar_enlace(true, 1000, 2), "red: informar el enlace")?;
    let dirs = esperar_direcciones(p, e.id, 7000, "la dirección de enlace local preferida", |d| {
        d.iter().any(|x| x.origen == origen_direccion6::ENLACE_LOCAL && x.estado == estado_direccion6::PREFERIDA)
    })?;
    e.ll = dirs.iter().find(|x| x.origen == origen_direccion6::ENLACE_LOCAL).map_or(NO_ESPECIFICADA, |x| x.direccion);
    e.par.vaciar();

    // --- Confirmación rápida y prefijo delegado, sin direcciones ---------------------------------------------
    r(p.cliente.pedir_prefijo6(e.id, true), "red: CONFIG6 PEDIR_PREFIJO")?;
    let (u, solicit) = esperar_dhcp(&e, 6000, "el SOLICIT de prefijo", dhcp6::tipo::SOLICIT, |_| true)?;
    exigir(u.v.destino == DHCP6_SERVIDORES && u.v.origen == e.ll, || {
        format!("el SOLICIT va de {} a {}", texto_ip6(&u.v.origen), texto_ip6(&u.v.destino))
    })?;
    exigir(solicit.rapid_commit, || "el SOLICIT no ofrece la confirmación rápida (opción 14) y debe ofrecerla por omisión".into())?;
    exigir(solicit.ia_pd.len() == 1 && solicit.ia_pd[0].prefijos.is_empty(), || "el SOLICIT no trae una asociación de prefijos vacía (IA_PD)".into())?;
    exigir(solicit.ia_na.is_empty(), || "el SOLICIT pide direcciones y el router no anunció M ni se forzó".into())?;
    detalle.push(String::from("SOLICIT con confirmación rápida (opción 14) y una IA_PD vacía, sin IA_NA"));
    let iaid = solicit.ia_pd[0].iaid;
    let respuesta = dhcp6::Mensaje {
        tipo: dhcp6::tipo::REPLY,
        xid: solicit.xid,
        cliente_id: solicit.cliente_id.clone(),
        servidor_id: SERVIDOR_ID.to_vec(),
        rapid_commit: true,
        ia_pd: vec![dhcp6::IaPd {
            iaid,
            t1: 100,
            t2: 160,
            prefijos: vec![dhcp6::IaPrefijo { prefijo: PREFIJO_PD, largo: 56, preferida_s: 200, valida_s: 300 }],
            estado: None,
        }],
        dns: vec![DNS6_PD],
        dominios: DOMINIOS6.iter().map(|d| String::from(*d)).collect(),
        ..dhcp6::Mensaje::default()
    };
    enviar_dhcp(&e, &respuesta)?;
    let lista = esperar_prefijos(p, e.id, 3000, "el prefijo delegado", |l| l.iter().any(|x| x.prefijo == PREFIJO_PD && x.largo == 56))?;
    let pd = lista.iter().find(|x| x.prefijo == PREFIJO_PD).ok_or_else(|| Falla::texto("falta el prefijo delegado"))?;
    exigir(pd.interfaz == e.id && pd.valida_s <= 300 && pd.valida_s > 250 && pd.preferida_s <= 200 && pd.preferida_s > 150, || {
        format!("el prefijo dice interfaz {}, válido {} s y preferido {} s", pd.interfaz, pd.valida_s, pd.preferida_s)
    })?;
    // Sin ADVERTISE ni REQUEST: el REPLY con confirmación rápida era el arrendamiento.
    let despues = e.par.reunir(900, |_| false);
    exigir(contar_tipo(&despues, dhcp6::tipo::REQUEST) == 0, || "tras el REPLY con confirmación rápida el cliente mandó un REQUEST".into())?;
    detalle.push(format!("REPLY con confirmación rápida: prefijo {}/56 válido {} s, sin REQUEST", texto_ip6(&PREFIJO_PD), pd.valida_s));
    let dominios = dominios_de(p, e.id, origen_dominio::DHCP6)?;
    exigir(dominios == DOMINIOS6.to_vec(), || format!("los dominios de DHCPv6 son {:?} y debían ser {:?}", dominios, DOMINIOS6))?;
    let dns = r(p.cliente.dns_ip(), "red: DNS_IP")?;
    exigir(dns.iter().any(|x| x.familia == familia::IPV6 && x.direccion == DNS6_PD && x.interfaz == e.id), || {
        format!("el DNS de DHCPv6 no entró a la lista: {:?}", dns.iter().map(|x| (texto_ip6(&x.direccion), x.interfaz)).collect::<Vec<_>>())
    })?;
    let texto = r(p.cliente.detalle(e.id), "red: DETALLE")?;
    exigir(texto.contains("prefijo delegado") && texto.contains("dhcp6.nuvarok.prueba"), || format!("el DETALLE no muestra el prefijo ni los dominios: {:?}", texto))?;
    detalle.push(format!("dominios de DHCPv6: {}; DNS {}", dominios.join(", "), texto_ip6(&DNS6_PD)));

    // --- RELEASE sin respuesta: cuatro intentos con esperas que se duplican -----------------------------------
    e.par.vaciar();
    r(p.cliente.pedir_prefijo6(e.id, false), "red: CONFIG6 dejar de pedir prefijo")?;
    let mut momentos: Vec<i64> = Vec::new();
    let mut xid = None;
    for k in 0..4 {
        let (_, rel) = esperar_dhcp(&e, if k == 0 { 3000 } else { 9000 }, "el RELEASE del prefijo", dhcp6::tipo::RELEASE, |_| true)?;
        momentos.push(monotonico());
        exigir(rel.servidor_id == SERVIDOR_ID.to_vec() && rel.ia_na.is_empty() && rel.ia_pd.len() == 1, || {
            "el RELEASE no nombra al servidor o no lleva solo la IA_PD".into()
        })?;
        exigir(rel.ia_pd[0].prefijos.iter().any(|x| x.prefijo == PREFIJO_PD && x.largo == 56), || "el RELEASE no nombra el prefijo".into())?;
        exigir(xid.is_none_or(|x| x == rel.xid), || "los reintentos del RELEASE cambian de transacción".into())?;
        xid = Some(rel.xid);
    }
    let esperas: Vec<i64> = momentos.windows(2).map(|w| (w[1] - w[0]) / 1_000_000).collect();
    exigir(
        (700..=1500).contains(&esperas[0]) && (1400..=2900).contains(&esperas[1]) && (2600..=6000).contains(&esperas[2]) && esperas[0] < esperas[1] && esperas[1] < esperas[2],
        || format!("las esperas entre los reintentos del RELEASE fueron {:?} ms y debían ser de 1, 2 y 4 s con su desfase", esperas),
    )?;
    // Y se detiene: el quinto no sale.
    let quinto = esperar_dhcp(&e, 10_000, "un quinto RELEASE", dhcp6::tipo::RELEASE, |_| true);
    exigir(quinto.is_err(), || "salió un quinto RELEASE y el máximo es de 4 intentos".into())?;
    let lista = r(p.cliente.prefijos6(e.id), "red: PREFIJOS6")?;
    exigir(lista.is_empty(), || "el prefijo siguió en la lista tras soltarlo".into())?;
    detalle.push(format!("RELEASE sin respuesta: 4 intentos separados {:?} ms y ninguno más", esperas));

    // --- Sin confirmación rápida: SOLICIT, ADVERTISE, REQUEST y REPLY con direcciones y prefijo ------------------
    r(p.cliente.rapid_commit6(e.id, false), "red: CONFIG6 RAPID_COMMIT")?;
    r(p.cliente.forzar_dhcp6(e.id, true), "red: CONFIG6 FORZAR_DHCP6")?;
    r(p.cliente.pedir_prefijo6(e.id, true), "red: CONFIG6 PEDIR_PREFIJO")?;
    e.par.vaciar();
    let (_, solicit) = esperar_dhcp(&e, 8000, "el SOLICIT de direcciones y prefijo", dhcp6::tipo::SOLICIT, |m| !m.ia_na.is_empty() && !m.ia_pd.is_empty())?;
    exigir(!solicit.rapid_commit, || "con la confirmación rápida apagada el SOLICIT la ofrece".into())?;
    let iaid = solicit.ia_na[0].iaid;
    let dada: Ip6 = ip6([0x2001, 0x0db8, 0x0077, 0, 0, 0, 0xd00d, 4]);
    let oferta = dhcp6::Mensaje {
        tipo: dhcp6::tipo::ADVERTISE,
        xid: solicit.xid,
        cliente_id: solicit.cliente_id.clone(),
        servidor_id: SERVIDOR_ID.to_vec(),
        preferencia: Some(255),
        ia_na: vec![dhcp6::IaNa { iaid, t1: 100, t2: 160, direcciones: vec![dhcp6::IaDir { dir: dada, preferida_s: 200, valida_s: 300 }], estado: None }],
        ia_pd: vec![dhcp6::IaPd {
            iaid,
            t1: 100,
            t2: 160,
            prefijos: vec![dhcp6::IaPrefijo { prefijo: PREFIJO_PD, largo: 56, preferida_s: 200, valida_s: 300 }],
            estado: None,
        }],
        dns: vec![DNS6_PD],
        dominios: DOMINIOS6.iter().map(|d| String::from(*d)).collect(),
        ..dhcp6::Mensaje::default()
    };
    enviar_dhcp(&e, &oferta)?;
    let (_, pedido) = esperar_dhcp(&e, 4000, "el REQUEST", dhcp6::tipo::REQUEST, |_| true)?;
    // Cada intercambio lleva su transacción (RFC 8415 16.1).
    exigir(pedido.xid != solicit.xid, || "el REQUEST repite la transacción del SOLICIT".into())?;
    exigir(!pedido.rapid_commit && pedido.servidor_id == SERVIDOR_ID.to_vec() && pedido.ia_na.len() == 1 && pedido.ia_pd.len() == 1, || {
        "el REQUEST ofrece la confirmación rápida, no nombra al servidor o le falta una asociación".into()
    })?;
    enviar_dhcp(&e, &dhcp6::Mensaje { tipo: dhcp6::tipo::REPLY, preferencia: None, xid: pedido.xid, ..oferta })?;
    esperar_direcciones(p, e.id, 6000, "la dirección de DHCPv6 preferida", |d| d.iter().any(|x| x.direccion == dada && x.estado == estado_direccion6::PREFERIDA))?;
    esperar_prefijos(p, e.id, 3000, "el prefijo del REPLY", |l| l.iter().any(|x| x.prefijo == PREFIJO_PD))?;
    detalle.push(String::from("sin confirmación rápida: SOLICIT, ADVERTISE, REQUEST y REPLY con una dirección y un prefijo"));

    // --- RELEASE con respuesta: se detiene aunque IPv6 ya esté apagado --------------------------------------------
    e.par.vaciar();
    r(p.cliente.activar6(e.id, false), "red: CONFIG6 apagar")?;
    let (_, rel) = esperar_dhcp(&e, 3000, "el RELEASE de la dirección y el prefijo", dhcp6::tipo::RELEASE, |_| true)?;
    exigir(
        rel.ia_na.iter().any(|ia| ia.direcciones.iter().any(|x| x.dir == dada)) && rel.ia_pd.iter().any(|ia| ia.prefijos.iter().any(|x| x.prefijo == PREFIJO_PD)),
        || "el RELEASE no nombra la dirección y el prefijo".into(),
    )?;
    enviar_dhcp(&e, &dhcp6::Mensaje { tipo: dhcp6::tipo::REPLY, xid: rel.xid, cliente_id: rel.cliente_id.clone(), servidor_id: SERVIDOR_ID.to_vec(), ..dhcp6::Mensaje::default() })?;
    let despues = e.par.reunir(2600, |_| false);
    exigir(contar_tipo(&despues, dhcp6::tipo::RELEASE) == 0, || "tras el REPLY al RELEASE siguieron los reintentos".into())?;
    detalle.push(String::from("el REPLY al RELEASE llegó con IPv6 apagado y detuvo los reintentos (ninguno más en 2,6 s)"));
    r(p.cliente.forzar_dhcp6(e.id, false), "red: CONFIG6 FORZAR_DHCP6")?;
    r(p.cliente.pedir_prefijo6(e.id, false), "red: CONFIG6 PEDIR_PREFIJO")?;
    r(p.cliente.rapid_commit6(e.id, true), "red: CONFIG6 RAPID_COMMIT")?;
    Ok(dice(
        "hizo de servidor DHCPv6: confirmación rápida con un prefijo delegado, el camino largo con dirección y prefijo, y RELEASE con y sin respuesta",
        "el SOLICIT ofreció la confirmación rápida y el REPLY bastó; el prefijo y los dominios salieron en PREFIJOS6 y DOMINIOS; el RELEASE sin respuesta se reintentó 4 veces (1, 2 y 4 s) y con respuesta se detuvo",
    ))
}
