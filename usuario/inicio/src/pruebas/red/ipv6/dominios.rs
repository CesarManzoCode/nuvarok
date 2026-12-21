//! Pruebas de la lista de búsqueda de dominios (parte de las pruebas de IPv6; usa la interfaz de las
//! pruebas de SLAAC y el servidor DHCP de IPv4 simulado):
//!
//! - **DNSSL en un anuncio de router** (RFC 8106): el dominio entra a `DOMINIOS` con su vigencia y
//!   sale cuando un anuncio nuevo lo da con vigencia 0.
//! - **Orden de los candidatos**: un nombre sin puntos se prueba con cada dominio y al final solo; uno con
//!   puntos, solo y luego con los dominios; uno que termina en punto es absoluto.
//! - **Resolución con búsqueda**: el servidor simulado contesta «no existe» al primer dominio y la dirección
//!   al segundo, y el resolutor llega a ella sin que quien llama lo sepa.
//!
//! La lista de búsqueda de DHCP de IPv4 (opción 119) se comprueba en la prueba de rutas y DNS del DHCP, y la
//! de DHCPv6 en la de confirmación rápida y prefijos. Nada de esto toca ningún disco.

use super::*;

use red::origen_dominio;
use red::trama6::opcion_dnssl;

const DOMINIO_RA: &str = "ra.nuvarok.prueba";

/// Un anuncio de router con el prefijo de las pruebas y una opción DNSSL.
fn trama_ra_dnssl(vigencia_s: u32) -> Vec<u8> {
    let (prefijo, _) = anuncio_normal();
    let mut carga = Vec::new();
    carga.extend_from_slice(&0u32.to_be_bytes());
    carga.extend_from_slice(&0u32.to_be_bytes());
    carga.extend_from_slice(&opcion_enlace(opcion_nd::ENLACE_ORIGEN, &MAC_ROUTER6));
    carga.extend_from_slice(&opcion_prefijo(&prefijo));
    carga.extend_from_slice(&opcion_dnssl(vigencia_s, &[String::from(DOMINIO_RA)]));
    trama_icmp6(MAC_ROUTER6, mac_de_grupo(&TODOS_NODOS), &ROUTER_LL, &TODOS_NODOS, 255, tipo_icmp6::ANUNCIO_ROUTER, 0, [LIMITE_ANUNCIADO, 0, 0x07, 0x08], &carga)
}

/// Los dominios de la interfaz que dio un origen, con su vigencia.
fn dominios_de(p: &Prueba, id: u32, origen: u8) -> Result<Vec<(String, u32)>, Falla> {
    let l = r(p.cliente.dominios(), "red: DOMINIOS")?;
    Ok(l.iter().filter(|d| d.interfaz == id && d.origen == origen).map(|d| (d.nombre_texto(), d.vigencia_s)).collect())
}

pub fn dnssl(p: &Prueba, esc: &mut Option<Esc6Publico>, detalle: &mut Vec<String>) -> R {
    let e = escenario(esc)?;
    e.par.enviar(&trama_ra_dnssl(600))?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(3000));
    let lista = loop {
        let l = dominios_de(p, e.id, origen_dominio::ANUNCIO)?;
        if !l.is_empty() {
            break l;
        }
        if limite.vencido() {
            return Err(Falla::texto("en 3 s el dominio de la opción DNSSL no llegó a DOMINIOS"));
        }
        hilo::dormir(Duracion::desde_ms(20));
    };
    exigir(lista.len() == 1 && lista[0].0 == DOMINIO_RA && lista[0].1 <= 600 && lista[0].1 > 500, || {
        format!("la lista del anuncio es {:?} y debía ser {} con unos 600 s", lista, DOMINIO_RA)
    })?;
    detalle.push(format!("DNSSL: {} por {} s", lista[0].0, lista[0].1));
    // Vigencia 0: el dominio deja de valer (RFC 8106 5.2).
    e.par.enviar(&trama_ra_dnssl(0))?;
    let limite = Instante::ahora().mas(Duracion::desde_ms(3000));
    loop {
        if dominios_de(p, e.id, origen_dominio::ANUNCIO)?.is_empty() {
            break;
        }
        if limite.vencido() {
            return Err(Falla::texto("un anuncio con vigencia 0 no quitó el dominio de DNSSL"));
        }
        hilo::dormir(Duracion::desde_ms(20));
    }
    detalle.push(String::from("un anuncio con vigencia 0 lo quitó"));
    Ok(dice(
        "mandó anuncios de router con una opción DNSSL",
        "el dominio entró a DOMINIOS con su vigencia y salió con vigencia 0",
    ))
}

/// El nombre que pregunta una consulta DNS, en minúsculas y con puntos.
fn nombre_de_consulta(consulta: &[u8]) -> String {
    let mut nombre = String::new();
    let mut pos = 12;
    while let Some(&n) = consulta.get(pos) {
        if n == 0 {
            break;
        }
        if !nombre.is_empty() {
            nombre.push('.');
        }
        for b in consulta.get(pos + 1..pos + 1 + usize::from(n)).unwrap_or(&[]) {
            nombre.push(char::from(b.to_ascii_lowercase()));
        }
        pos += 1 + usize::from(n);
    }
    nombre
}

/// «No existe» (NXDOMAIN) a una consulta.
fn respuesta_no_existe(consulta: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&consulta[0..2]);
    m.extend_from_slice(&0x8183u16.to_be_bytes());
    m.extend_from_slice(&1u16.to_be_bytes());
    m.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    m.extend_from_slice(&consulta[12..]);
    m
}

pub fn busqueda(p: &Prueba, detalle: &mut Vec<String>) -> R {
    let par = prueba_par_ipv4(p)?;
    // El orden de los candidatos.
    let res = Resolutor::nuevo();
    let posicion = |lista: &[String], x: &str| lista.iter().position(|y| y == x);
    let sin_puntos = res.candidatos(&p.cliente, "Servidor");
    let (d1, d2) = (format!("servidor.{}", DOMINIOS_DHCP[0]), format!("servidor.{}", DOMINIOS_DHCP[1]));
    exigir(
        posicion(&sin_puntos, &d1).is_some_and(|a| posicion(&sin_puntos, &d2).is_some_and(|b| a < b)) && sin_puntos.last().map(String::as_str) == Some("servidor"),
        || format!("los candidatos de «Servidor» son {:?}: debían ir los dominios en orden y al final el nombre solo, en minúsculas", sin_puntos),
    )?;
    let con_puntos = res.candidatos(&p.cliente, "a.b");
    exigir(con_puntos.first().map(String::as_str) == Some("a.b") && posicion(&con_puntos, &format!("a.b.{}", DOMINIOS_DHCP[0])).is_some(), || {
        format!("los candidatos de «a.b» son {:?}: debía ir primero el nombre solo y luego los dominios", con_puntos)
    })?;
    let absoluto = res.candidatos(&p.cliente, "absoluto.");
    exigir(absoluto == vec![String::from("absoluto")], || format!("los candidatos de «absoluto.» son {:?} y es un nombre absoluto", absoluto))?;
    detalle.push(format!("candidatos de «servidor»: {}", sin_puntos.join(", ")));

    // La resolución: el primer dominio no lo conoce y el segundo sí.
    par.anunciarse_v4()?;
    let canal = r(p.cliente.conectar_canal(), "red: CONECTAR")?;
    let hilo_dns = en_segundo_plano("dns-busqueda", move || {
        let c = Cliente::nuevo(canal);
        let mut res = Resolutor::nuevo();
        res.resolver_buscando_en(&c, DirSocket::v4(IP_PAR, PUERTO_DNS), "servidor", TipoRegistro::A, Duracion::desde_s(8))
    })?;
    let objetivo = d2.clone();
    let mut preguntados: Vec<String> = Vec::new();
    for _ in 0..8 {
        let u = par.esperar(5000, "una consulta DNS de la búsqueda", |t| udp_visto(t).filter(|u| u.ip_destino == IP_PAR && u.puerto_destino == PUERTO_DNS))?;
        let nombre = nombre_de_consulta(&u.datos);
        let cuerpo = if nombre == objetivo { respuesta_dns(&u.datos, &[(1u16, REMOTO4.to_vec())], 300) } else { respuesta_no_existe(&u.datos) };
        preguntados.push(nombre.clone());
        par.enviar(&trama_udp(MAC_PAR, MAC_PROPIA, IP_PAR, IP_OFRECIDA, PUERTO_DNS, u.puerto_origen, &cuerpo))?;
        if nombre == objetivo {
            break;
        }
    }
    let resultado = hilo_dns.esperar(8000)?.map_err(|x| Falla::texto(format!("la resolución con búsqueda falló tras preguntar {:?}: {}", preguntados, x)))?;
    exigir(resultado.direcciones == vec![DirIp::V4(REMOTO4)], || format!("la resolución dio {:?}", resultado.direcciones))?;
    exigir(preguntados.last() == Some(&d2) && posicion(&preguntados, &d1).is_some_and(|a| a + 1 < preguntados.len()), || {
        format!("se preguntó {:?}: «{}» debía ir antes de «{}», que dio la respuesta", preguntados, d1, d2)
    })?;
    detalle.push(format!("«servidor» se preguntó como {}; la última dio {}", preguntados.join(" → "), texto_ip(&REMOTO4)));
    Ok(dice(
        "pidió la orden de candidatos de la búsqueda y resolvió un nombre sin puntos con un servidor simulado",
        "el primer dominio dijo «no existe» y el segundo dio la dirección; «absoluto.» no se completa",
    ))
}
