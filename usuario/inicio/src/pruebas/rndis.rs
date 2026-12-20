//! La red por el celular (Samsung `04e8:6864`, «conexión compartida por USB»,
//! RNDIS), que hoy es el internet de César.
//!
//! El servicio `usb` reconoce la función RNDIS del celular, la inicializa y la
//! registra en el servicio `red` como interfaz externa; esta sección lo
//! comprueba de punta a punta, contra la red real del celular:
//! 1. si el celular está conectado (por el árbol del servicio `usb`) y si su
//!    función RNDIS la atiende un manejador; si no está conectado, lo dice y
//!    no es un fallo;
//! 2. la interfaz RNDIS en `red`: nombre, MAC, MTU y enlace;
//! 3. el DHCP pedido por el servicio `red`: dirección, máscara, puerta de
//!    enlace y DNS;
//! 4. un ping a la puerta de enlace.
//!
//! Nunca toca un disco. Todo lo que sale por la red real son las tramas del
//! DHCP, del ARP y del eco a la puerta de enlace del celular.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::hilo;
use nv::tiempo::{Duracion, Instante};

use red::cliente::{texto_ip, texto_mac};
use red::protocolo::{InfoInterfaz, configuracion, tipo_interfaz};
use red::{Cliente as ClienteRed, ErrorRed, OpcionesPing};
use usb::{Cliente as ClienteUsb, EntradaUsb};

use super::red::{Prueba as PruebaRed, describir};
use super::usb::Prueba as PruebaUsb;
use crate::informe::{Falla, Informe, R, dice, exigir};

/// Fabricante y modelo del celular de César.
const CELULAR: (u16, u16) = (0x04e8, 0x6864);
/// Cuánto se espera a que aparezca la interfaz en `red` tras ver el celular.
const ESPERA_INTERFAZ_S: u64 = 20;
/// Cuánto se espera a que la interfaz tenga enlace.
const ESPERA_ENLACE_S: u64 = 15;
/// Cuánto se espera la dirección por DHCP (el cliente reintenta a los 4, 12, 28 s…).
const ESPERA_DHCP_S: u64 = 40;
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
    puerta: Option<[u8; 4]>,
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
    if e.interfaz.is_none() {
        return;
    }
    informe.probar_con("DHCP por el servicio red: dirección, puerta de enlace y DNS", |detalle| {
        dhcp(red, &mut e, detalle)
    });
    informe.probar_con("Ping a la puerta de enlace del celular", |detalle| ping(red, &e, detalle));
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
        detalle.push(String::from("(el árbol USB no tiene ese aparato; si lo conectó después de que inicio miró el árbol, vuelva a arrancar)"));
        return Ok(String::from(
            "el celular (04e8:6864) no está conectado a ningún puerto USB: no hay red por el celular que probar",
        ));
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
