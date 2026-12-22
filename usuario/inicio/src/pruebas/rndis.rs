//! La red por el celular (Samsung `04e8:6864`, «conexión compartida por USB»,
//! RNDIS), que hoy es el internet de César.
//!
//! El servicio `usb` reconoce la función RNDIS del celular, la inicializa y la
//! registra en el servicio `red` como interfaz externa; esta sección lo
//! comprueba de punta a punta, contra la red real del celular:
//! 1. si el celular está conectado (por el árbol del servicio `usb`) y si su
//!    función RNDIS la atiende un manejador; si no está conectado, o está con
//!    la conexión compartida apagada, es «no soportado» y dice por qué;
//! 2. la interfaz RNDIS en `red`: nombre, MAC, MTU y enlace;
//! 3. el DHCP pedido por el servicio `red`: dirección, máscara, puerta de
//!    enlace y DNS;
//! 4. un ping a la puerta de enlace;
//! 5. que sea la ruta por omisión (con la Ethernet sin cable) y una consulta
//!    DNS real al servidor que dio;
//! 6. una conexión TCP con una petición HTTP a un servidor público;
//! 7. la velocidad de una descarga corta (como mucho 2 MB);
//! 8. IPv6, si el celular lo anuncia: dirección, ping a su puerta y, con una
//!    dirección global, HTTP;
//! 9. el estado del manejador: contadores y la bitácora de los mensajes RNDIS.
//!
//! Nunca toca un disco. Por la red real salen el DHCP, el ARP, el eco a la
//! puerta, las consultas DNS de `example.com` y del servidor de la descarga y
//! las dos peticiones HTTP, sin ningún dato de la máquina.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use nv::hilo;
use nv::tiempo::{Duracion, Instante, plazo_en};

use red::cliente::{texto_ip, texto_mac};
use red::dns::{ErrorDns, Resolutor, TipoRegistro};
use red::protocolo::{InfoInterfaz, configuracion, estado_direccion6, origen_direccion6, tipo_interfaz};
use red::trama::{DirIp, Ip4};
use red::trama6::texto_ip6;
use red::{Cliente as ClienteRed, ConexionTcp, DirSocket, ErrorRed, OpcionesPing};
use usb::{Cliente as ClienteUsb, EntradaUsb};

use super::red::{Prueba as PruebaRed, describir};
use super::usb::Prueba as PruebaUsb;
use crate::informe::{Falla, Informe, R, dice, exigir};

/// Fabricante y modelo del celular de César.
const CELULAR: (u16, u16) = (0x04e8, 0x6864);
/// Cuánto se espera a que aparezca la interfaz en `red` tras ver el celular.
const ESPERA_INTERFAZ_S: u64 = 15;
/// Cuánto se espera a que la interfaz tenga enlace.
const ESPERA_ENLACE_S: u64 = 10;
/// Cuánto se espera la dirección por DHCP (el cliente reintenta a los 4, 12, 28 s…).
const ESPERA_DHCP_S: u64 = 30;
/// Cuánto se espera la dirección de IPv6, que llega con el anuncio de router.
const ESPERA_IPV6_S: u64 = 4;
/// El sitio de la petición HTTP.
const SITIO: &str = "example.com";
/// De dónde se baja para medir: (servidor, ruta). Se usa el primero que conteste.
const DESCARGAS: [(&str, &str); 2] = [("speed.cloudflare.com", "/__down?bytes=2000000"), ("cachefly.cachefly.net", "/10mb.test")];
/// Lo más que se baja y lo más que dura la descarga.
const MAX_DESCARGA: usize = 2_000_000;
const PLAZO_DESCARGA_S: u64 = 6;
/// Cuánto se espera al DNS del celular: con los datos móviles dormidos, la primera respuesta tarda (E-212).
const ESPERA_DNS_S: u64 = 20;
/// Pings a la puerta de enlace antes de rendirse.
const INTENTOS_PING: u16 = 4;
/// Líneas del registro del servicio `usb` que se muestran si algo falla.
const LINEAS_REGISTRO: usize = 80;

/// Lo que va quedando de un paso al otro.
#[derive(Default)]
struct Estado {
    /// El celular está en el árbol USB.
    conectado: bool,
    /// Su función RNDIS tiene manejador.
    con_rndis: bool,
    /// La interfaz en `red`.
    interfaz: Option<InfoInterfaz>,
    /// La puerta de enlace que dio el DHCP.
    puerta: Option<Ip4>,
    /// Las direcciones de `SITIO`.
    sitio: Vec<Ip4>,
}

pub fn ejecutar(informe: &mut Informe, usb: Option<&PruebaUsb>, red: Option<&PruebaRed>) {
    informe.seccion("Red por el celular (RNDIS por USB)");
    let mut e = Estado::default();
    informe.probar_con("Celular Samsung (04e8:6864) por USB: conectado y función RNDIS", |detalle| {
        presencia(usb, &mut e, detalle)
    });
    if !e.conectado {
        return;
    }
    informe.probar_con("Interfaz RNDIS en el servicio red: MAC, MTU y enlace", |detalle| {
        interfaz(usb, red, &mut e, detalle)
    });
    if e.interfaz.is_some() {
        informe.probar_con("DHCP por el servicio red: dirección, puerta de enlace y DNS", |detalle| {
            dhcp(red, &mut e, detalle)
        });
        informe.probar_con("Ping a la puerta de enlace del celular", |detalle| ping(red, &e, detalle));
        informe.probar_con("Ruta por omisión por el celular y consulta DNS real", |detalle| ruta_y_dns(red, &mut e, detalle));
        informe.probar_con("TCP y HTTP a un servidor público por el celular", |detalle| http(red, &e, detalle));
        informe.probar_con("Velocidad de una descarga corta por el celular", |detalle| velocidad(red, &e, detalle));
        informe.probar_con("IPv6 por el celular: SLAAC, ping a la puerta y HTTP", |detalle| ipv6(red, &e, detalle));
    }
    informe.probar_con("Manejador RNDIS: estado, contadores y mensajes intercambiados", |detalle| {
        estado(usb, red, &e, detalle)
    });
}

fn texto_registro(cliente: &ClienteUsb, solo_rndis: bool) -> Vec<String> {
    match cliente.registro(0) {
        Ok((lineas, _)) => {
            let mut elegidas: Vec<String> =
                lineas.into_iter().filter(|l| !solo_rndis || l.contains("rndis") || l.starts_with("ERROR")).collect();
            let desde = elegidas.len().saturating_sub(LINEAS_REGISTRO);
            elegidas.drain(..desde);
            elegidas
        }
        Err(e) => alloc::vec![format!("no se pudo leer el registro del servicio usb: {} ({:?})", e.nombre(), e)],
    }
}

fn es_rndis(e: &EntradaUsb) -> bool {
    e.manejador().contains("rndis")
}

fn linea_de(e: &EntradaUsb) -> String {
    let mut interfaces = String::new();
    for r in e.resumen.iter().take(usize::from(e.interfaces).min(e.resumen.len())) {
        interfaces.push_str(&format!(
            " {:02x}/{:02x}/{:02x}{}",
            r.clase,
            r.subclase,
            r.protocolo,
            if r.atendida != 0 { "*" } else { "" }
        ));
    }
    format!(
        "{:04x}:{:04x} «{}» de «{}» · {} · puerto raíz {}, ruta {:#x} · {} interfaces{} · atendido por «{}»",
        e.fabricante,
        e.producto,
        e.producto_texto(),
        e.fabricante_texto(),
        usb::nombre_velocidad(e.velocidad),
        e.puerto_raiz,
        e.ruta,
        e.interfaces,
        interfaces,
        e.manejador()
    )
}

/// ¿Está el celular? ¿Lo atiende el manejador RNDIS?
fn presencia(usb: Option<&PruebaUsb>, e: &mut Estado, detalle: &mut Vec<String>) -> R {
    let usb = usb.ok_or_else(|| Falla::texto("el servicio usb no está corriendo: no se puede ver si el celular está conectado"))?;
    let (lista, _) = usb.cliente().listar().map_err(|x| Falla::con_error("usb: LISTAR", x))?;
    let celular: Vec<&EntradaUsb> = lista.iter().filter(|a| !a.es_controlador() && (a.fabricante, a.producto) == CELULAR).collect();
    let rndis: Vec<&EntradaUsb> = lista.iter().filter(|a| !a.es_controlador() && es_rndis(a)).collect();
    if celular.is_empty() && rndis.is_empty() {
        let otros: Vec<&EntradaUsb> = lista.iter().filter(|a| !a.es_controlador() && a.fabricante == CELULAR.0).collect();
        for a in &otros {
            detalle.push(linea_de(a));
        }
        let porque = match otros.first() {
            Some(a) => format!(
                "el celular está conectado como {:04x}:{:04x}, con la conexión compartida por USB apagada: enciéndala en el celular y vuelva a correr la prueba",
                a.fabricante, a.producto
            ),
            None => String::from("el celular (04e8:6864) no está conectado a ningún puerto USB: no hay red por el celular que probar"),
        };
        return Err(Falla::con_error(porque, Error::NoSoportado));
    }
    e.conectado = true;
    for a in celular.iter().chain(rndis.iter().filter(|r| (r.fabricante, r.producto) != CELULAR)) {
        detalle.push(linea_de(a));
    }
    e.con_rndis = !rndis.is_empty();
    if !e.con_rndis {
        e.conectado = false;
        detalle.push(String::from("registro del servicio usb (lo que dice de este aparato):"));
        detalle.extend(texto_registro(usb.cliente(), false));
        return Err(Falla::texto(format!(
            "el celular está conectado ({}) pero ningún manejador atiende su función RNDIS: o el uso de internet por USB está apagado en el celular (entonces solo muestra almacenamiento o depuración), o la función no se reconoció; el registro está debajo",
            linea_de(celular[0])
        )));
    }
    Ok(dice(
        "pidió el árbol al servicio usb",
        format!("celular conectado: {}", linea_de(rndis[0])),
    ))
}

/// La interfaz RNDIS en `red`.
fn buscar_interfaz(red: &ClienteRed) -> Result<Option<InfoInterfaz>, Falla> {
    let lista = red.interfaces().map_err(|x| falla("red: INTERFACES", x))?;
    Ok(lista.into_iter().find(|i| i.tipo == tipo_interfaz::EXTERNA && i.nombre().starts_with("rndis")))
}

fn falla(que: &str, e: ErrorRed) -> Falla {
    match e {
        ErrorRed::Sistema(s) => Falla::con_error(que, s),
        otro => Falla::texto(format!("{}: {}", que, otro)),
    }
}

fn interfaz(usb: Option<&PruebaUsb>, red: Option<&PruebaRed>, e: &mut Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo: la interfaz RNDIS no tiene dónde registrarse"))?;
    let cliente = red.cliente();
    let limite = Instante::ahora().mas(Duracion::desde_s(ESPERA_INTERFAZ_S));
    let encontrada = loop {
        if let Some(i) = buscar_interfaz(cliente)? {
            break Some(i);
        }
        if limite.vencido() {
            break None;
        }
        hilo::dormir(Duracion::desde_ms(200));
    };
    let Some(mut info) = encontrada else {
        if let Some(u) = usb {
            detalle.push(String::from("líneas del registro del servicio usb sobre el RNDIS:"));
            detalle.extend(texto_registro(u.cliente(), true));
        }
        for i in cliente.interfaces().unwrap_or_default() {
            detalle.push(describir(&i));
        }
        return Err(Falla::texto(format!(
            "en {} s el servicio red no tuvo ninguna interfaz externa «rndis»: el manejador no terminó de inicializar el celular o red no la registró (mire las líneas de abajo)",
            ESPERA_INTERFAZ_S
        )));
    };
    // El enlace puede tardar unos segundos tras registrarse.
    let limite = Instante::ahora().mas(Duracion::desde_s(ESPERA_ENLACE_S));
    while info.enlace == 0 && !limite.vencido() {
        hilo::dormir(Duracion::desde_ms(200));
        if let Some(i) = buscar_interfaz(cliente)? {
            info = i;
        }
    }
    detalle.push(describir(&info));
    if let Ok(texto) = cliente.detalle(info.id) {
        for l in texto.lines() {
            detalle.push(String::from(l));
        }
    }
    let resumen = format!(
        "{} (id {}): MAC {}, MTU {}, {}",
        info.nombre(),
        info.id,
        texto_mac(&info.mac),
        info.mtu,
        if info.enlace != 0 {
            format!("con enlace{}", if info.velocidad != 0 { format!(" a {} Mbit/s", info.velocidad) } else { String::new() })
        } else {
            String::from("SIN enlace")
        }
    );
    let tiene_enlace = info.enlace != 0;
    e.interfaz = Some(info);
    if !tiene_enlace {
        if let Some(u) = usb {
            detalle.push(String::from("líneas del registro del servicio usb sobre el RNDIS:"));
            detalle.extend(texto_registro(u.cliente(), true));
        }
        return Err(Falla::texto(format!(
            "la interfaz existe pero no tiene enlace tras {} s: {}",
            ESPERA_ENLACE_S, resumen
        )));
    }
    Ok(dice("miró las interfaces de red", resumen))
}

fn dhcp(red: Option<&PruebaRed>, e: &mut Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo"))?;
    let cliente = red.cliente();
    let id = e.interfaz.as_ref().map(|i| i.id).ok_or_else(|| Falla::texto("no hay interfaz RNDIS"))?;
    cliente.dhcp(id).map_err(|x| falla("red: DHCP", x))?;
    let inicio = Instante::ahora();
    let limite = inicio.mas(Duracion::desde_s(ESPERA_DHCP_S));
    let info = loop {
        hilo::dormir(Duracion::desde_ms(250));
        let lista = cliente.interfaces().map_err(|x| falla("red: INTERFACES", x))?;
        let Some(i) = lista.into_iter().find(|i| i.id == id) else {
            return Err(Falla::texto("la interfaz RNDIS desapareció de la lista mientras se esperaba el DHCP (¿se desconectó el celular?)"));
        };
        if i.direccion != [0; 4] {
            break i;
        }
        if limite.vencido() {
            detalle.push(describir(&i));
            if let Ok(texto) = cliente.detalle(id) {
                for l in texto.lines() {
                    detalle.push(String::from(l));
                }
            }
            return Err(Falla::texto(format!(
                "en {} s el celular no dio dirección por DHCP; la interfaz está así (el diario y los contadores, debajo)",
                ESPERA_DHCP_S
            )));
        }
    };
    let tardo = inicio.transcurrido();
    let dns = cliente.dns().map_err(|x| falla("red: DNS", x))?;
    detalle.push(describir(&info));
    let servidores: Vec<String> = dns.iter().map(|d| texto_ip(&d.direccion)).collect();
    detalle.push(format!(
        "dirección {}/{} · puerta de enlace {} · DNS {} · servidor DHCP {} · arrendamiento {} s",
        texto_ip(&info.direccion),
        texto_ip(&info.mascara),
        texto_ip(&info.puerta),
        if servidores.is_empty() { String::from("(ninguno)") } else { servidores.join(", ") },
        texto_ip(&info.servidor_dhcp),
        info.arrendamiento_s
    ));
    exigir(info.configuracion == configuracion::DHCP, || {
        format!("la interfaz tiene dirección pero no por DHCP (configuración {})", info.configuracion)
    })?;
    exigir(info.puerta != [0; 4], || {
        format!("el celular dio la dirección {} pero ninguna puerta de enlace", texto_ip(&info.direccion))
    })?;
    e.puerta = Some(info.puerta);
    exigir(!servidores.is_empty(), || {
        String::from("el celular no dio ningún servidor DNS (la dirección y la puerta sí)")
    })?;
    Ok(dice(
        "pidió DHCP por el servicio red",
        format!(
            "dirección {}/{}, puerta de enlace {}, DNS {} en {}",
            texto_ip(&info.direccion),
            texto_ip(&info.mascara),
            texto_ip(&info.puerta),
            servidores.join(", "),
            tardo
        ),
    ))
}

fn ping(red: Option<&PruebaRed>, e: &Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo"))?;
    let puerta = e.puerta.ok_or_else(|| Falla::texto("no hay puerta de enlace: falló el DHCP"))?;
    let cliente = red.cliente();
    let mut ultimo: Option<ErrorRed> = None;
    for intento in 1..=INTENTOS_PING {
        let opciones = OpcionesPing { plazo: Duracion::desde_s(3), secuencia: intento, ..OpcionesPing::default() };
        match cliente.ping(puerta, &opciones) {
            Ok(r) => {
                detalle.push(format!(
                    "intento {} de {}: respuesta de {} en {} (TTL {}, {} bytes)",
                    intento,
                    INTENTOS_PING,
                    texto_ip(&puerta),
                    r.ida_y_vuelta,
                    r.ttl,
                    r.bytes
                ));
                return Ok(dice(
                    format!("mandó un eco ICMP a la puerta de enlace {}", texto_ip(&puerta)),
                    format!("respuesta en {} (TTL {}) al intento {}", r.ida_y_vuelta, r.ttl, intento),
                ));
            }
            Err(x) => {
                detalle.push(format!("intento {} de {}: {}", intento, INTENTOS_PING, x));
                ultimo = Some(x);
            }
        }
    }
    if let Ok(lista) = cliente.interfaces() {
        for i in lista.iter().filter(|i| i.nombre().starts_with("rndis")) {
            detalle.push(describir(i));
        }
    }
    let causa = match ultimo {
        Some(ErrorRed::Sistema(s)) => Falla::con_error(format!("ping a {}", texto_ip(&puerta)), s),
        Some(otro) => Falla::texto(format!("ping a {}: {}", texto_ip(&puerta), otro)),
        None => Falla::texto("ping sin intentos"),
    };
    Err(Falla::texto(format!("la puerta de enlace no contestó en {} intentos: {}", INTENTOS_PING, causa)))
}

/// La interfaz como está ahora.
fn actual(cliente: &ClienteRed, e: &Estado) -> Result<InfoInterfaz, Falla> {
    let id = e.interfaz.as_ref().map(|i| i.id).ok_or_else(|| Falla::texto("no hay interfaz RNDIS"))?;
    cliente
        .interfaces()
        .map_err(|x| falla("red: INTERFACES", x))?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| Falla::texto("la interfaz RNDIS ya no está (¿se desconectó el celular?)"))
}

fn falla_dns(que: &str, e: ErrorDns) -> Falla {
    Falla::texto(format!("{}: {}", que, e))
}

fn ruta_y_dns(red: Option<&PruebaRed>, e: &mut Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo"))?;
    let cliente = red.cliente();
    let info = actual(cliente, e)?;
    let interfaces = cliente.interfaces().map_err(|x| falla("red: INTERFACES", x))?;
    let rutas = cliente.rutas().map_err(|x| falla("red: RUTAS", x))?;
    for r in &rutas {
        detalle.push(format!(
            "ruta {} máscara {} por {} interfaz {} métrica {}",
            texto_ip(&r.destino),
            texto_ip(&r.mascara),
            texto_ip(&r.puerta),
            interfaces.iter().find(|i| i.id == r.interfaz).map_or("?", |i| i.nombre()),
            r.metrica
        ));
    }
    let por_omision = rutas.iter().find(|r| r.destino == [0; 4] && r.mascara == [0; 4]).ok_or_else(|| {
        Falla::texto("no hay ninguna ruta por omisión de IPv4")
    })?;
    let cable = interfaces.iter().any(|i| i.tipo == tipo_interfaz::INTEGRADA && i.enlace != 0 && i.direccion != [0; 4]);
    if cable {
        detalle.push(String::from(
            "la Ethernet tiene cable y dirección: por métrica la ruta por omisión es la suya, y las pruebas de internet salen por ella",
        ));
    } else {
        exigir(por_omision.interfaz == info.id, || {
            format!("sin cable en la Ethernet, la ruta por omisión es de la interfaz {} y no de {}", por_omision.interfaz, info.id)
        })?;
    }
    let servidor = cliente
        .dns()
        .map_err(|x| falla("red: DNS", x))?
        .into_iter()
        .find(|d| d.interfaz == info.id)
        .ok_or_else(|| Falla::texto("el celular no dio servidor DNS"))?;
    let inicio = Instante::ahora();
    let res = Resolutor::nuevo()
        .resolver_en(cliente, servidor.direccion, SITIO, TipoRegistro::A, Duracion::desde_s(ESPERA_DNS_S))
        .map_err(|x| falla_dns(&format!("consulta de {} al DNS {}", SITIO, texto_ip(&servidor.direccion)), x))?;
    e.sitio = res.direcciones.iter().filter_map(|d| d.v4()).collect();
    let direcciones: Vec<String> = e.sitio.iter().map(texto_ip).collect();
    exigir(!direcciones.is_empty(), || format!("la respuesta de {} no trae direcciones IPv4", SITIO))?;
    Ok(dice(
        format!("miró las rutas y consultó {} al DNS del celular ({})", SITIO, texto_ip(&servidor.direccion)),
        format!(
            "ruta por omisión por {} · {} → {} en {}",
            texto_ip(&por_omision.puerta),
            SITIO,
            direcciones.join(", "),
            inicio.transcurrido()
        ),
    ))
}

/// Se conecta al puerto 80 de la primera dirección que conteste.
fn conectar(cliente: &ClienteRed, destinos: &[DirSocket], detalle: &mut Vec<String>) -> Result<ConexionTcp, Falla> {
    let mut ultimo = None;
    for d in destinos.iter().take(3) {
        match cliente.conectar_tcp(*d, None, 0, Duracion::desde_s(4)) {
            Ok(c) => return Ok(c),
            Err(x) => {
                detalle.push(format!("TCP a {}: {}", d, x));
                ultimo = Some(x);
            }
        }
    }
    Err(match ultimo {
        Some(x) => falla("red: CONECTAR_TCP al puerto 80", x),
        None => Falla::texto("no hay ninguna dirección a la que conectarse (falló la consulta DNS)"),
    })
}

fn pedir(conexion: &mut ConexionTcp, sitio: &str, ruta: &str) -> Result<(), Falla> {
    let peticion = format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: cliente-de-prueba\r\nAccept: */*\r\nConnection: close\r\n\r\n", ruta, sitio);
    conexion
        .enviar_todo(peticion.as_bytes(), plazo_en(Duracion::desde_s(4)))
        .map_err(|x| falla("red: enviar la petición HTTP", x))
}

/// La primera línea de una respuesta HTTP.
fn primera_linea(respuesta: &[u8]) -> String {
    let fin = respuesta.iter().position(|&b| b == b'\r' || b == b'\n').unwrap_or(respuesta.len().min(80));
    String::from_utf8_lossy(&respuesta[..fin]).into_owned()
}

/// Pide `/` de `SITIO` y exige una respuesta 200.
fn pagina(cliente: &ClienteRed, destinos: &[DirSocket], detalle: &mut Vec<String>) -> Result<(String, usize, Duracion), Falla> {
    let inicio = Instante::ahora();
    let mut conexion = conectar(cliente, destinos, detalle)?;
    let establecida = inicio.transcurrido();
    detalle.push(format!("TCP establecido con {} en {}", conexion.remoto(), establecida));
    pedir(&mut conexion, SITIO, "/")?;
    let plazo = plazo_en(Duracion::desde_s(5));
    let mut respuesta: Vec<u8> = Vec::new();
    let mut buf = alloc::vec![0u8; 4096];
    loop {
        match conexion.recibir(&mut buf, plazo) {
            Ok(0) => break,
            Ok(n) => respuesta.extend_from_slice(&buf[..n]),
            Err(x) => {
                if respuesta.is_empty() {
                    return Err(falla("red: recibir la respuesta HTTP", x));
                }
                detalle.push(format!("la recepción terminó con {} tras {} bytes", x, respuesta.len()));
                break;
            }
        }
        if respuesta.len() > 64 * 1024 {
            break;
        }
    }
    let _ = cliente.cerrar_tcp(conexion);
    let linea = primera_linea(&respuesta);
    exigir(linea.starts_with("HTTP/1.") && linea.contains(" 200"), || {
        format!("se esperaba 200 y {} contestó «{}» ({} bytes)", SITIO, linea, respuesta.len())
    })?;
    Ok((linea, respuesta.len(), establecida))
}

fn http(red: Option<&PruebaRed>, e: &Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo"))?;
    let destinos: Vec<DirSocket> = e.sitio.iter().map(|&d| DirSocket::v4(d, 80)).collect();
    let inicio = Instante::ahora();
    let (linea, bytes, establecida) = pagina(red.cliente(), &destinos, detalle)?;
    Ok(dice(
        format!("pidió por HTTP la página de {}", SITIO),
        format!("«{}», {} bytes; TCP en {}, todo en {}", linea, bytes, establecida, inicio.transcurrido()),
    ))
}

/// Baja `ruta` de `sitio` hasta `MAX_DESCARGA` bytes o `PLAZO_DESCARGA_S`: (bytes de
/// cuerpo, cuánto tardaron en llegar).
fn descargar(
    cliente: &ClienteRed,
    servidor: Ip4,
    sitio: &str,
    ruta: &str,
    detalle: &mut Vec<String>,
) -> Result<(usize, Duracion), Falla> {
    let direcciones = Resolutor::nuevo()
        .resolver_en(cliente, servidor, sitio, TipoRegistro::A, Duracion::desde_s(ESPERA_DNS_S / 2))
        .map_err(|x| falla_dns(&format!("consulta de {}", sitio), x))?;
    let destinos: Vec<DirSocket> = direcciones.direcciones.iter().filter_map(|d| d.v4()).map(|d| DirSocket::v4(d, 80)).collect();
    let mut conexion = conectar(cliente, &destinos, detalle)?;
    pedir(&mut conexion, sitio, ruta)?;
    let limite = Instante::ahora().mas(Duracion::desde_s(PLAZO_DESCARGA_S));
    let mut cabecera: Vec<u8> = Vec::new();
    let mut cuerpo = 0usize;
    let mut comienzo: Option<Instante> = None;
    let mut buf = alloc::vec![0u8; 32 * 1024];
    let mut tardo = Duracion::CERO;
    while cuerpo < MAX_DESCARGA && !limite.vencido() {
        let n = match conexion.recibir(&mut buf, limite.plazo()) {
            Ok(0) => break,
            Ok(n) => n,
            Err(x) => {
                if cuerpo == 0 {
                    return Err(falla("red: recibir la descarga", x));
                }
                detalle.push(format!("la descarga terminó con {} tras {} bytes", x, cuerpo));
                break;
            }
        };
        match comienzo {
            Some(t) => {
                cuerpo += n;
                tardo = t.transcurrido();
            }
            None => {
                cabecera.extend_from_slice(&buf[..n]);
                if let Some(fin) = cabecera.windows(4).position(|v| v == b"\r\n\r\n") {
                    let linea = primera_linea(&cabecera);
                    exigir(linea.contains(" 200"), || format!("{} contestó «{}»", sitio, linea))?;
                    cuerpo = cabecera.len() - fin - 4;
                    comienzo = Some(Instante::ahora());
                } else {
                    exigir(cabecera.len() < 16 * 1024, || format!("{} no terminó sus cabeceras en 16 KiB", sitio))?;
                }
            }
        }
    }
    // Lo que falte no se baja: son datos del celular.
    let _ = conexion.abortar(plazo_en(Duracion::desde_s(1)));
    exigir(cuerpo > 0, || format!("de {} no llegó ningún byte del archivo en {} s", sitio, PLAZO_DESCARGA_S))?;
    Ok((cuerpo, tardo))
}

fn velocidad(red: Option<&PruebaRed>, e: &Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo"))?;
    let cliente = red.cliente();
    let info = actual(cliente, e)?;
    let servidor = cliente
        .dns()
        .map_err(|x| falla("red: DNS", x))?
        .into_iter()
        .find(|d| d.interfaz == info.id)
        .ok_or_else(|| Falla::texto("el celular no dio servidor DNS"))?
        .direccion;
    let mut ultima = Falla::texto("no hay de dónde bajar");
    for (sitio, ruta) in DESCARGAS {
        match descargar(cliente, servidor, sitio, ruta, detalle) {
            Ok((bytes, tardo)) => {
                let ms = tardo.como_ms().max(1);
                let decimas = (bytes as u64 * 8 * 10) / (ms * 1000);
                if let Ok(ahora) = actual(cliente, e) {
                    detalle.push(describir(&ahora));
                }
                return Ok(dice(
                    format!("bajó de {} por HTTP", sitio),
                    format!("{} KB en {} ms: {}.{} Mbit/s", bytes / 1000, ms, decimas / 10, decimas % 10),
                ));
            }
            Err(x) => {
                detalle.push(format!("{}: {}", sitio, x));
                ultima = x;
            }
        }
    }
    Err(ultima)
}

fn ipv6(red: Option<&PruebaRed>, e: &Estado, detalle: &mut Vec<String>) -> R {
    let red = red.ok_or_else(|| Falla::texto("el servicio red no está corriendo"))?;
    let cliente = red.cliente();
    let info = actual(cliente, e)?;
    let limite = Instante::ahora().mas(Duracion::desde_s(ESPERA_IPV6_S));
    let (direcciones, puerta) = loop {
        let direcciones: Vec<_> = cliente.direcciones6(info.id).map_err(|x| falla("red: DIRECCIONES6", x))?;
        let utiles = direcciones.iter().any(|d| {
            d.origen != origen_direccion6::ENLACE_LOCAL && d.estado != estado_direccion6::TENTATIVA
        });
        let puerta = cliente
            .rutas6()
            .map_err(|x| falla("red: RUTAS6", x))?
            .into_iter()
            .find(|r| r.interfaz == info.id && r.largo == 0 && r.puerta != [0; 16])
            .map(|r| r.puerta);
        if (utiles && puerta.is_some()) || limite.vencido() {
            break (direcciones, puerta);
        }
        hilo::dormir(Duracion::desde_ms(200));
    };
    for d in &direcciones {
        detalle.push(format!("dirección {}/{} (origen {}, estado {})", texto_ip6(&d.direccion), d.largo, d.origen, d.estado));
    }
    let propias: Vec<_> = direcciones
        .iter()
        .filter(|d| d.origen != origen_direccion6::ENLACE_LOCAL && d.estado != estado_direccion6::TENTATIVA)
        .collect();
    let (Some(puerta), false) = (puerta, propias.is_empty()) else {
        return Err(Falla::con_error(
            "el celular no anuncia IPv6 con router y prefijo (su red móvil no lo da o no lo comparte)",
            Error::NoSoportado,
        ));
    };
    detalle.push(format!("puerta de enlace IPv6: {}", texto_ip6(&puerta)));
    let mut eco = None;
    for k in 1..=3u16 {
        let opciones = OpcionesPing { plazo: Duracion::desde_s(2), secuencia: k, ..OpcionesPing::default() };
        match cliente.ping_ip(DirSocket::v6_ambito(puerta, 0, info.id), 0, &opciones) {
            Ok(r) => {
                eco = Some(r);
                break;
            }
            Err(x) => detalle.push(format!("ping {} a la puerta IPv6: {}", k, x)),
        }
    }
    let eco = eco.ok_or_else(|| Falla::texto(format!("la puerta de enlace IPv6 {} no contestó tres pings", texto_ip6(&puerta))))?;
    detalle.push(format!("ping a la puerta IPv6: {}", eco.ida_y_vuelta));
    // Solo una dirección global (2000::/3) sale a internet; las locales únicas no.
    if !propias.iter().any(|d| d.direccion[0] & 0xe0 == 0x20) {
        return Ok(dice(
            "formó su dirección con el anuncio del celular e hizo ping a la puerta",
            format!("sin dirección global: el celular comparte IPv6 solo en la red local; puerta en {}", eco.ida_y_vuelta),
        ));
    }
    let servidor = cliente
        .dns()
        .map_err(|x| falla("red: DNS", x))?
        .into_iter()
        .find(|d| d.interfaz == info.id)
        .ok_or_else(|| Falla::texto("el celular no dio servidor DNS"))?
        .direccion;
    let res = Resolutor::nuevo()
        .resolver_en(cliente, servidor, SITIO, TipoRegistro::Aaaa, Duracion::desde_s(ESPERA_DNS_S / 2))
        .map_err(|x| falla_dns(&format!("consulta AAAA de {}", SITIO), x))?;
    let destinos: Vec<DirSocket> = res
        .direcciones
        .iter()
        .filter_map(|d| match d {
            DirIp::V6(a) => Some(DirSocket::v6(*a, 80)),
            DirIp::V4(_) => None,
        })
        .collect();
    let (linea, bytes, establecida) = pagina(cliente, &destinos, detalle)?;
    Ok(dice(
        format!("formó su dirección, hizo ping a la puerta y pidió {} por IPv6", SITIO),
        format!("puerta en {}; «{}», {} bytes, TCP en {}", eco.ida_y_vuelta, linea, bytes, establecida),
    ))
}

/// Lo que dice el manejador de sí mismo y lo que `red` cuenta de la interfaz.
fn estado(usb: Option<&PruebaUsb>, red: Option<&PruebaRed>, e: &Estado, detalle: &mut Vec<String>) -> R {
    let usb = usb.ok_or_else(|| Falla::texto("el servicio usb no está corriendo"))?;
    if let (Some(red), Some(i)) = (red, e.interfaz.as_ref()) {
        match red.cliente().detalle(i.id) {
            Ok(texto) => {
                detalle.push(String::from("interfaz en red:"));
                detalle.extend(texto.lines().map(String::from));
            }
            Err(x) => detalle.push(format!("red: DETALLE de la interfaz {}: {}", i.id, x)),
        }
    }
    let lineas = usb.cliente().detalle().map_err(|x| Falla::con_error("usb: DETALLE", x))?;
    if lineas.is_empty() {
        detalle.push(String::from("registro del servicio usb:"));
        detalle.extend(texto_registro(usb.cliente(), false));
        return Err(Falla::texto("ningún manejador RNDIS está atendiendo al celular (se desconectó o no arrancó)"));
    }
    let resumen = lineas.iter().find(|l| l.starts_with("rndis:")).cloned().unwrap_or_default();
    let activo = resumen.contains("paso Activo");
    detalle.extend(lineas);
    if !activo {
        detalle.push(String::from("registro del servicio usb:"));
        detalle.extend(texto_registro(usb.cliente(), true));
    }
    exigir(activo, || format!("el manejador no está en marcha: {}", resumen))?;
    Ok(dice("pidió al servicio usb el detalle del manejador", resumen))
}
