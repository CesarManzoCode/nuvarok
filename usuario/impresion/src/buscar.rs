//! La búsqueda de equipos en la red local: DNS-SD sobre mDNS (RFC 6762 y 6763),
//! con las consultas de una sola vez desde un puerto propio (§5.1: contestan
//! directo, sin unirse al grupo), y WS-Discovery (un `Probe` y el `Get` de los
//! datos de quien conteste). Todo lo que llega es de cualquiera de la red.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};
use red::cliente::{Cliente as Red, DirSocket, SocketIp};
use red::protocolo::{familia, tipo_interfaz};
use red::trama::DirIp;

use crate::escaner::sane;
use crate::flujo::{Flujo, TcpFlujo, ipv4, texto_de};
use crate::http;
use crate::uri::{Esquema, Uri};
use crate::xml::{self, Elemento};

const MDNS: u16 = 5353;
const MDNS4: [u8; 4] = [224, 0, 0, 251];
const MDNS6: [u8; 16] = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xfb];
const WSD: u16 = 3702;
const WSD4: [u8; 4] = [239, 255, 255, 250];
const WSD6: [u8; 16] = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0c];

const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;
const A: u16 = 1;
const AAAA: u16 = 28;

const MAX_REGISTROS: usize = 2048;
const MAX_METADATOS: usize = 256 * 1024;

/// Qué se encontró, de lo más preferible para imprimir a lo menos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Servicio {
    Ipp,
    Ipps,
    Tubo,
    Lpd,
    Escl,
    Escls,
    Wsd,
    /// Un `saned`; ofrece los escáneres de su máquina.
    Sane,
}

impl Servicio {
    pub fn escanea(self) -> bool {
        matches!(self, Servicio::Escl | Servicio::Escls | Servicio::Wsd | Servicio::Sane)
    }
}

pub struct Hallado {
    pub servicio: Servicio,
    pub nombre: String,
    pub modelo: String,
    pub uri: Uri,
    /// Lo que es igual en los distintos servicios de un mismo equipo.
    pub equipo: String,
    /// El `pdl` de la impresora: los formatos que admite.
    pub formatos: String,
}

const TIPOS: [(&str, Servicio); 7] = [
    ("_ipp", Servicio::Ipp),
    ("_ipps", Servicio::Ipps),
    ("_pdl-datastream", Servicio::Tubo),
    ("_printer", Servicio::Lpd),
    ("_uscan", Servicio::Escl),
    ("_uscans", Servicio::Escls),
    ("_sane-port", Servicio::Sane),
];

type Nombre = Vec<Vec<u8>>;

enum Dato {
    Ptr(Nombre),
    Srv(u16, Nombre),
    Txt(Vec<String>),
    Direccion(DirIp, u16),
}

struct Registro {
    nombre: Nombre,
    dato: Dato,
}

fn igual(a: &[Vec<u8>], b: &[Vec<u8>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn etiquetas(partes: &[&str]) -> Nombre {
    partes.iter().flat_map(|p| p.split('.')).filter(|p| !p.is_empty()).map(|p| p.as_bytes().to_vec()).collect()
}

fn texto_nombre(n: &[Vec<u8>]) -> String {
    let partes: Vec<String> = n.iter().map(|e| String::from_utf8_lossy(e).into_owned()).collect();
    partes.join(".")
}

fn consulta(nombre: &[Vec<u8>], tipo: u16) -> Vec<u8> {
    // Id 0, sin banderas, una pregunta.
    let mut q = alloc::vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for e in nombre {
        let n = e.len().min(63);
        q.push(n as u8);
        q.extend_from_slice(&e[..n]);
    }
    q.push(0);
    q.extend_from_slice(&tipo.to_be_bytes());
    q.extend_from_slice(&1u16.to_be_bytes());
    q
}

fn corto(m: &[u8], i: usize) -> Option<u16> {
    m.get(i..i.checked_add(2)?).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

/// Un nombre desde `i`, con sus punteros de compresión; devuelve dónde sigue.
fn nombre_dns(m: &[u8], mut i: usize) -> Option<(Nombre, usize)> {
    let mut n = Vec::new();
    let mut sigue = None;
    let mut saltos = 0;
    let mut bytes = 0;
    loop {
        let largo = usize::from(*m.get(i)?);
        match largo & 0xC0 {
            0 if largo == 0 => return Some((n, sigue.unwrap_or(i + 1))),
            0 => {
                let e = m.get(i + 1..i + 1 + largo)?;
                bytes += largo + 1;
                if bytes > 255 {
                    return None;
                }
                n.push(e.to_vec());
                i += 1 + largo;
            }
            0xC0 => {
                let destino = usize::from(corto(m, i)? & 0x3FFF);
                saltos += 1;
                // Solo hacia atrás: así no hay ciclos.
                if saltos > 32 || destino >= i {
                    return None;
                }
                sigue.get_or_insert(i + 2);
                i = destino;
            }
            _ => return None,
        }
    }
}

/// Los registros de una respuesta mDNS que llegó por `interfaz`.
fn leer_mensaje(m: &[u8], interfaz: u16, salida: &mut Vec<Registro>) -> Option<()> {
    if m.len() < 12 || m[2] & 0x80 == 0 {
        return None;
    }
    let preguntas = corto(m, 4)?;
    let registros = u32::from(corto(m, 6)?) + u32::from(corto(m, 8)?) + u32::from(corto(m, 10)?);
    let mut i = 12;
    for _ in 0..preguntas {
        i = nombre_dns(m, i)?.1 + 4;
    }
    for _ in 0..registros {
        let (nombre, j) = nombre_dns(m, i)?;
        let tipo = corto(m, j)?;
        let largo = usize::from(corto(m, j + 8)?);
        let desde = j + 10;
        let datos = m.get(desde..desde.checked_add(largo)?)?;
        i = desde + largo;
        let dato = match tipo {
            PTR => Dato::Ptr(nombre_dns(m, desde)?.0),
            SRV if largo >= 7 => Dato::Srv(corto(m, desde + 4)?, nombre_dns(m, desde + 6)?.0),
            TXT => {
                let mut textos = Vec::new();
                let mut r = datos;
                while let Some((&n, resto)) = r.split_first() {
                    let Some((t, resto)) = resto.split_at_checked(usize::from(n)) else { break };
                    textos.push(String::from_utf8_lossy(t).into_owned());
                    r = resto;
                }
                Dato::Txt(textos)
            }
            A => Dato::Direccion(DirIp::V4(datos.try_into().ok()?), interfaz),
            AAAA => Dato::Direccion(DirIp::V6(datos.try_into().ok()?), interfaz),
            _ => continue,
        };
        if salida.len() >= MAX_REGISTROS {
            return Some(());
        }
        salida.push(Registro { nombre, dato });
    }
    Some(())
}

/// Un socket por familia y las interfaces por las que preguntar.
struct Sondas {
    sockets: Vec<(u16, SocketIp)>,
    interfaces: Vec<(u32, bool)>,
}

impl Sondas {
    fn abrir(red: &Red) -> Result<Sondas, String> {
        let lista = red.interfaces().map_err(|e| format!("no se pudieron ver las interfaces de red: {}", e))?;
        let interfaces: Vec<(u32, bool)> = lista
            .iter()
            .filter(|i| i.tipo != tipo_interfaz::BUCLE && i.enlace == 1)
            .map(|i| (i.id, i.direccion != [0; 4]))
            .collect();
        if interfaces.is_empty() {
            return Err(String::from("ninguna interfaz de red tiene enlace"));
        }
        let mut sockets = Vec::new();
        let mut fallo = String::new();
        for f in [familia::IPV4, familia::IPV6] {
            match red.abrir_udp_ip(0, 0, u32::from(f)) {
                Ok(s) => sockets.push((f, s)),
                Err(e) => fallo = format!("no se pudo abrir un socket UDP: {}", e),
            }
        }
        if sockets.is_empty() {
            return Err(fallo);
        }
        Ok(Sondas { sockets, interfaces })
    }

    /// Manda `datos` al grupo por todas las interfaces.
    fn difundir(&self, grupo4: [u8; 4], grupo6: [u8; 16], puerto: u16, datos: &[u8]) {
        for (f, s) in &self.sockets {
            for &(id, con_ipv4) in &self.interfaces {
                let destino = if *f == familia::IPV4 {
                    if !con_ipv4 {
                        continue;
                    }
                    DirSocket::v4(grupo4, puerto)
                } else {
                    DirSocket::v6_ambito(grupo6, puerto, id)
                };
                // Una interfaz por la que no salga se queda sin preguntar; las
                // respuestas de las demás llegan igual.
                let _ = s.enviar_desde(u16::try_from(id).unwrap_or(0), destino, None, datos);
            }
        }
    }

    /// Entrega lo que llegue hasta `limite` a `con`.
    fn escuchar(&self, limite: Instante, mut con: impl FnMut(&[u8], DirSocket, u16)) {
        let mut vueltas = 0u32;
        loop {
            let mut hubo = false;
            for (_, s) in &self.sockets {
                if let Ok(d) = s.leer() {
                    hubo = true;
                    con(&d.datos, d.remoto, d.interfaz);
                }
            }
            vueltas = vueltas.saturating_add(1);
            if limite.vencido() || vueltas > 100_000 {
                return;
            }
            if !hubo {
                nv::hilo::dormir(Duracion::desde_ms(20));
            }
        }
    }

    fn cerrar(self, red: &Red) {
        for (_, s) in &self.sockets {
            let _ = red.cerrar_udp_ip(s);
        }
    }
}

fn preguntar(sondas: &Sondas, preguntas: &[(Nombre, u16)], espera: Duracion, salida: &mut Vec<Registro>) {
    for (n, t) in preguntas {
        sondas.difundir(MDNS4, MDNS6, MDNS, &consulta(n, *t));
    }
    let mitad = Duracion::desde_ms(espera.como_ms() / 2);
    for vuelta in 0..2 {
        sondas.escuchar(Instante::ahora().mas(mitad), |m, _, interfaz| {
            leer_mensaje(m, interfaz, salida);
        });
        // Los datagramas se pierden: se pregunta dos veces.
        if vuelta == 0 {
            for (n, t) in preguntas {
                sondas.difundir(MDNS4, MDNS6, MDNS, &consulta(n, *t));
            }
        }
    }
}

fn direcciones_de<'a>(registros: &'a [Registro], equipo: &'a [Vec<u8>]) -> impl Iterator<Item = (DirIp, u16)> + 'a {
    registros.iter().filter_map(move |r| match r.dato {
        Dato::Direccion(ip, i) if igual(&r.nombre, equipo) => Some((ip, i)),
        _ => None,
    })
}

fn enlace_local(a: &[u8; 16]) -> bool {
    a[0] == 0xfe && a[1] & 0xc0 == 0x80
}

/// La dirección más cómoda de usar, escrita para una URI.
fn elegir(registros: &[Registro], equipo: &[Vec<u8>]) -> Option<String> {
    let todas: Vec<(DirIp, u16)> = direcciones_de(registros, equipo).collect();
    let v4 = todas.iter().find(|(ip, _)| matches!(ip, DirIp::V4(_)));
    let global = todas.iter().find(|(ip, _)| matches!(ip, DirIp::V6(a) if !enlace_local(a)));
    let (ip, interfaz) = *v4.or(global).or_else(|| todas.first())?;
    Some(match ip {
        DirIp::V6(a) if enlace_local(&a) => format!("{}%{}", texto_de(&ip), interfaz),
        _ => texto_de(&ip),
    })
}

fn txt<'a>(textos: &'a [String], clave: &str) -> &'a str {
    textos
        .iter()
        .find_map(|t| {
            let (k, v) = t.split_once('=')?;
            k.eq_ignore_ascii_case(clave).then_some(v)
        })
        .unwrap_or("")
}

/// Los equipos que se anuncian por DNS-SD.
fn por_mdns(sondas: &Sondas) -> Vec<Hallado> {
    let mut registros = Vec::new();
    let preguntas: Vec<(Nombre, u16)> = TIPOS.iter().map(|(t, _)| (etiquetas(&[t, "_tcp", "local"]), PTR)).collect();
    preguntar(sondas, &preguntas, Duracion::desde_ms(2500), &mut registros);

    let mut instancias: Vec<(Nombre, Servicio)> = Vec::new();
    for ((tipo, _), (_, servicio)) in preguntas.iter().zip(TIPOS) {
        for r in &registros {
            if let Dato::Ptr(instancia) = &r.dato
                && igual(&r.nombre, tipo)
                && !instancias.iter().any(|(i, s)| *s == servicio && igual(i, instancia))
                && instancias.len() < 128
            {
                instancias.push((instancia.clone(), servicio));
            }
        }
    }
    // Lo que no vino como dato adicional se pide aparte.
    let mut faltan = Vec::new();
    for (i, _) in &instancias {
        if !registros.iter().any(|r| matches!(r.dato, Dato::Srv(..)) && igual(&r.nombre, i)) {
            faltan.push((i.clone(), SRV));
        }
        if !registros.iter().any(|r| matches!(r.dato, Dato::Txt(_)) && igual(&r.nombre, i)) {
            faltan.push((i.clone(), TXT));
        }
    }
    if !faltan.is_empty() {
        preguntar(sondas, &faltan, Duracion::desde_ms(1000), &mut registros);
    }
    let mut equipos: Vec<Nombre> = Vec::new();
    for r in &registros {
        if let Dato::Srv(_, equipo) = &r.dato
            && direcciones_de(&registros, equipo).next().is_none()
            && !equipos.iter().any(|e| igual(e, equipo))
        {
            equipos.push(equipo.clone());
        }
    }
    if !equipos.is_empty() {
        let preguntas: Vec<(Nombre, u16)> = equipos.iter().flat_map(|e| [(e.clone(), A), (e.clone(), AAAA)]).collect();
        preguntar(sondas, &preguntas, Duracion::desde_ms(1000), &mut registros);
    }

    let mut hallados = Vec::new();
    for (instancia, servicio) in instancias {
        let Some((puerto, equipo)) = registros.iter().find_map(|r| match &r.dato {
            Dato::Srv(p, e) if igual(&r.nombre, &instancia) => Some((*p, e)),
            _ => None,
        }) else {
            continue;
        };
        // El puerto 0 dice que el equipo no ofrece ese servicio.
        if puerto == 0 {
            continue;
        }
        let textos: &[String] = registros
            .iter()
            .find_map(|r| match &r.dato {
                Dato::Txt(t) if igual(&r.nombre, &instancia) => Some(t.as_slice()),
                _ => None,
            })
            .unwrap_or(&[]);
        let Some(direccion) = elegir(&registros, equipo) else { continue };
        let (esquema, ruta) = match servicio {
            Servicio::Ipp => (Esquema::Ipp, txt(textos, "rp").to_string()),
            Servicio::Ipps => (Esquema::Ipps, txt(textos, "rp").to_string()),
            Servicio::Tubo => (Esquema::Tubo, String::new()),
            Servicio::Lpd => (Esquema::Lpd, txt(textos, "rp").to_string()),
            Servicio::Escl | Servicio::Escls => {
                let rs = txt(textos, "rs").trim_matches('/');
                let esquema = if servicio == Servicio::Escls { Esquema::Https } else { Esquema::Http };
                (esquema, if rs.is_empty() { String::from("eSCL") } else { rs.to_string() })
            }
            Servicio::Sane => (Esquema::Sane, String::new()),
            Servicio::Wsd => continue,
        };
        hallados.push(Hallado {
            servicio,
            nombre: instancia.first().map(|e| String::from_utf8_lossy(e).into_owned()).unwrap_or_default(),
            modelo: txt(textos, "ty").to_string(),
            uri: Uri::nueva(esquema, &direccion, puerto, &ruta),
            equipo: texto_nombre(equipo).to_ascii_lowercase(),
            formatos: txt(textos, "pdl").to_string(),
        });
    }
    hallados
}

/// Las direcciones de un nombre `.local`, preguntando por mDNS.
pub fn resolver_local(red: &Red, nombre: &str, puerto: u16) -> Result<Vec<DirSocket>, String> {
    let sondas = Sondas::abrir(red)?;
    let n = etiquetas(&[nombre]);
    let mut registros = Vec::new();
    preguntar(&sondas, &[(n.clone(), A), (n.clone(), AAAA)], Duracion::desde_ms(1500), &mut registros);
    sondas.cerrar(red);
    let mut v: Vec<DirSocket> = Vec::new();
    for (ip, interfaz) in direcciones_de(&registros, &n) {
        let d = match ip {
            DirIp::V6(a) if enlace_local(&a) => DirSocket::v6_ambito(a, puerto, u32::from(interfaz)),
            _ => DirSocket::de_ip(ip, puerto),
        };
        if !v.contains(&d) {
            v.push(d);
        }
    }
    if v.is_empty() {
        return Err(format!("nadie en la red dice llamarse «{}»", nombre));
    }
    v.sort_by_key(|d| !matches!(d.ip, DirIp::V4(_)));
    Ok(v)
}

fn identificador() -> String {
    let mut b = [0u8; 16];
    if nv::llamada::azar_obtener(&mut b).is_err() {
        b[..8].copy_from_slice(&nv::tiempo::monotonico().to_le_bytes());
    }
    let h = crate::flujo::hexadecimal(&b);
    format!("urn:uuid:{}-{}-4{}-a{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

const ESPACIOS: &str = "xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
xmlns:wsd=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
xmlns:wsdp=\"http://schemas.xmlsoap.org/ws/2006/02/devprof\"";

fn sondeo() -> String {
    format!(
        "<?xml version=\"1.0\"?><soap:Envelope {}><soap:Header>\
         <wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action>\
         <wsa:MessageID>{}</wsa:MessageID>\
         <wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>\
         </soap:Header><soap:Body><wsd:Probe><wsd:Types>wsdp:Device</wsd:Types></wsd:Probe></soap:Body></soap:Envelope>",
        ESPACIOS,
        identificador()
    )
}

fn pedir_datos(destino: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><soap:Envelope {}><soap:Header>\
         <wsa:Action>http://schemas.xmlsoap.org/ws/2004/09/transfer/Get</wsa:Action>\
         <wsa:MessageID>{}</wsa:MessageID>\
         <wsa:To>{}</wsa:To>\
         <wsa:ReplyTo><wsa:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:Address></wsa:ReplyTo>\
         </soap:Header><soap:Body/></soap:Envelope>",
        ESPACIOS,
        identificador(),
        xml::escapar(destino)
    )
}

/// Los servicios que aloja un equipo WSD: `(tipos, dirección)`.
fn alojados(red: &Red, uri: &Uri, punto: &str) -> Result<Vec<(String, String)>, String> {
    let mut flujo = TcpFlujo::conectar(red, &uri.equipo, uri.puerto)?;
    flujo.plazo(Duracion::desde_s(5));
    let cuerpo = pedir_datos(punto);
    let equipo = uri.autoridad();
    let pedido = http::Pedido {
        metodo: "POST",
        equipo: &equipo,
        ruta: &uri.ruta,
        tipo: Some("application/soap+xml; charset=utf-8"),
        cerrar: true,
        tope: MAX_METADATOS,
        autorizacion: None,
    };
    let mut escribir = |s: &mut dyn crate::documento::Salida| s.poner(cuerpo.as_bytes());
    let r = http::pedir(&mut flujo, &pedido, Some(&mut escribir))?;
    let arbol = xml::leer(&r.cuerpo.junto(MAX_METADATOS)?).ok_or_else(|| String::from("datos WSD mal formados"))?;
    let mut servicios: Vec<&Elemento> = Vec::new();
    arbol.todos("Hosted", &mut servicios);
    Ok(servicios
        .iter()
        .filter_map(|h| Some((h.valor("Types")?.to_string(), h.valor("Address")?.to_string())))
        .collect())
}

/// Los escáneres que contestan a WS-Discovery.
fn por_wsd(red: &Red, sondas: &Sondas, notas: &mut Vec<String>) -> Vec<Hallado> {
    let mensaje = sondeo();
    sondas.difundir(WSD4, WSD6, WSD, mensaje.as_bytes());
    // `(identidad, direcciones de sus datos, quién contestó)`.
    let mut equipos: Vec<(String, Vec<String>, DirSocket)> = Vec::new();
    for vuelta in 0..2 {
        sondas.escuchar(Instante::ahora().mas(Duracion::desde_ms(1500)), |m, remoto, _| {
            let Some(arbol) = xml::leer(m) else { return };
            let mut respuestas = Vec::new();
            arbol.todos("ProbeMatch", &mut respuestas);
            for r in respuestas {
                let identidad = r.valor("Address").unwrap_or("").to_string();
                let direcciones: Vec<String> = r.valor("XAddrs").unwrap_or("").split_whitespace().take(8).map(str::to_string).collect();
                if equipos.len() < 64 && !identidad.is_empty() && !equipos.iter().any(|e| e.0 == identidad) {
                    equipos.push((identidad, direcciones, remoto));
                }
            }
        });
        if vuelta == 0 {
            sondas.difundir(WSD4, WSD6, WSD, mensaje.as_bytes());
        }
    }
    let mut hallados = Vec::new();
    for (identidad, direcciones, remoto) in equipos {
        // Primero la dirección IPv4; se le habla a quien contestó, no a nombres.
        let mut uris: Vec<Uri> = direcciones.iter().filter_map(|d| Uri::leer(d).ok()).filter(|u| u.esquema == Esquema::Http).collect();
        uris.sort_by_key(|u| ipv4(&u.equipo).is_none());
        let Some(mut uri) = uris.into_iter().next() else { continue };
        uri.equipo = match remoto.ip {
            DirIp::V6(a) if enlace_local(&a) => format!("{}%{}", texto_de(&remoto.ip), remoto.ambito),
            _ => texto_de(&remoto.ip),
        };
        match alojados(red, &uri, &identidad) {
            Ok(servicios) => {
                for (tipos, direccion) in servicios {
                    if !tipos.contains("ScannerServiceType") {
                        continue;
                    }
                    let Ok(mut servicio) = Uri::leer(direccion.split_whitespace().next().unwrap_or("")) else { continue };
                    servicio.equipo = uri.equipo.clone();
                    hallados.push(Hallado {
                        servicio: Servicio::Wsd,
                        nombre: format!("escáner en {}", uri.equipo),
                        modelo: String::new(),
                        uri: servicio,
                        equipo: identidad.clone(),
                        formatos: String::new(),
                    });
                }
            }
            Err(e) => notas.push(format!("{} contestó a WS-Discovery pero no dio sus datos: {}", uri.equipo, e)),
        }
    }
    hallados
}

/// Cada servidor SANE anunciado se cambia por los escáneres que dice tener.
fn de_servidores_sane(red: &Red, hallados: &mut Vec<Hallado>, notas: &mut Vec<String>) {
    let (servidores, resto): (Vec<Hallado>, Vec<Hallado>) =
        core::mem::take(hallados).into_iter().partition(|h| h.servicio == Servicio::Sane);
    *hallados = resto;
    for s in servidores.into_iter().take(8) {
        match sane::aparatos(red, &s.uri) {
            Ok(aparatos) => {
                for (aparato, modelo) in aparatos.into_iter().take(16) {
                    hallados.push(Hallado {
                        servicio: Servicio::Sane,
                        nombre: modelo.trim().to_string(),
                        modelo: modelo.trim().to_string(),
                        uri: Uri::nueva(Esquema::Sane, &s.uri.equipo, s.uri.puerto, &aparato),
                        equipo: format!("{}#{}", s.equipo, aparato),
                        formatos: String::new(),
                    });
                }
            }
            Err(e) => notas.push(format!("el servidor SANE «{}» no dio sus escáneres: {}", s.nombre, e)),
        }
    }
}

/// Busca durante unos segundos. Devuelve lo hallado y lo que no salió bien.
pub fn buscar(red: &Red) -> (Vec<Hallado>, Vec<String>) {
    let mut notas = Vec::new();
    let sondas = match Sondas::abrir(red) {
        Ok(s) => s,
        Err(e) => return (Vec::new(), alloc::vec![e]),
    };
    let mut hallados = por_mdns(&sondas);
    de_servidores_sane(red, &mut hallados, &mut notas);
    let wsd = por_wsd(red, &sondas, &mut notas);
    // Un escáner que ya se anunció por eSCL no se repite por WSD.
    for w in wsd {
        let ya = hallados.iter().any(|h| h.servicio.escanea() && h.uri.equipo == w.uri.equipo);
        if !ya {
            hallados.push(w);
        }
    }
    sondas.cerrar(red);
    (hallados, notas)
}
