//! Cómo se le dicen las cosas a una persona: lo que comparten la orden `wifi`, la
//! ventana de redes y el indicador del escritorio.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::protocolo::{Clase, Estado, Fase, Tarjeta};

pub const SIN_TARJETA: &str = "No hay ninguna tarjeta Wi-Fi en esta máquina.";

/// Los métodos de 802.1X, en el orden de `Empresa::metodo`.
pub const METODOS: [&str; 4] = ["auto", "tls", "ttls", "peap"];
/// Lo de dentro del túnel, en el orden de `Empresa::interno`.
pub const INTERNOS: [&str; 4] = ["mschapv2", "pap", "gtc", "md5"];
/// En el orden de `PuntoAcceso::seguridad`.
pub const SEGURIDADES_PUNTO: [&str; 3] = ["wpa2+wpa3", "wpa2", "wpa3"];
pub const AHORROS: [&str; 3] = ["apagado", "normal", "maximo"];

/// La tarjeta con la que se trabaja si no se dice cuál: la primera que arrancó o,
/// sin ninguna, la primera.
pub fn elegir(tarjetas: &[Tarjeta]) -> Option<&Tarjeta> {
    tarjetas.iter().find(|t| t.lista).or_else(|| tarjetas.first())
}

/// El nombre de una red, sin las letras que descolocarían la pantalla.
pub fn nombre(ssid: &[u8]) -> String {
    String::from_utf8_lossy(ssid).chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

pub fn banda(mhz: u32) -> &'static str {
    match mhz {
        2400..=2500 => "2.4 GHz",
        4900..=5924 => "5 GHz",
        5925..=7125 => "6 GHz",
        _ => "",
    }
}

/// Las bandas de una tarjeta (bit 0: 2.4 GHz, 1: 5, 2: 6).
pub fn bandas(mascara: u32) -> String {
    let todas = ["2.4", "5", "6"];
    let suyas: Vec<&str> = todas.iter().enumerate().filter(|(k, _)| mascara & (1 << k) != 0).map(|(_, b)| *b).collect();
    format!("{} GHz", suyas.join(", "))
}

/// Cuántas de 4 barras da una calidad de 0 a 100.
pub fn barras(calidad: u32) -> u32 {
    match calidad {
        0 => 0,
        1..=29 => 1,
        30..=54 => 2,
        55..=79 => 3,
        _ => 4,
    }
}

pub fn clase(c: Clase) -> &'static str {
    match c {
        Clase::Abierta => "abierta",
        Clase::Wep => "WEP",
        Clase::Personal => "con contraseña",
        Clase::Empresa => "de empresa (802.1X)",
    }
}

pub fn fase(f: Fase) -> &'static str {
    match f {
        Fase::Desconectada => "sin conexión",
        Fase::Buscando => "buscando",
        Fase::Autenticando => "autenticando",
        Fase::Asociando => "asociando",
        Fase::Claves => "comprobando la contraseña",
        Fase::Conectada => "conectada",
        Fase::Apagada => "apagada",
    }
}

/// Lo que hay entre las primeras comillas que sigan a `tras`.
fn citado<'a>(texto: &'a str, tras: &str) -> Option<&'a str> {
    let resto = &texto[texto.find(tras)?..];
    let resto = &resto[resto.find('«')? + '«'.len_utf8()..];
    Some(&resto[..resto.find('»')?])
}

/// El fallo en palabras claras, y debajo el texto completo del servicio.
pub fn explicar(fallo: &str) -> String {
    if fallo.is_empty() {
        return String::new();
    }
    let hay = |t: &str| fallo.contains(t);
    let claro = if hay("firmware") && (hay("falta") || hay("ninguno de los firmware")) {
        match citado(fallo, "firmware") {
            Some(cual) => format!("Falta el firmware de la tarjeta: el archivo «{}».", cual),
            None => String::from("Falta el firmware de la tarjeta."),
        }
    } else if hay("contraseña no es") || hay("no sabe la contraseña") {
        String::from("La contraseña no es correcta.")
    } else if hay("sin DHCP") {
        String::from("La red no dio dirección (sin DHCP).")
    } else if hay("huella") {
        String::from("No se sabe si el servidor de identificación es el de la red: compruebe su huella.")
    } else if hay("rechazó la identidad") {
        String::from("La red no aceptó el usuario, la contraseña o el certificado.")
    } else if hay("no está a la vista") {
        String::from("La red no está a la vista.")
    } else if hay("interruptor") {
        String::from("La radio está apagada con el interruptor o la tecla del equipo.")
    } else if hay("certificado") {
        String::from("Hay un problema con un certificado.")
    } else {
        return String::from(fallo);
    };
    format!("{}\nDetalle: {}", claro, fallo)
}

pub fn texto_ip(ip: &[u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

pub fn texto_mac(mac: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5])
}

pub fn leer_ip(t: &str) -> Option<[u8; 4]> {
    let mut ip = [0u8; 4];
    let mut partes = t.trim().split('.');
    for b in &mut ip {
        let p = partes.next()?;
        if p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *b = p.parse().ok()?;
    }
    partes.next().is_none().then_some(ip)
}

/// `192.168.1.20/24`; sin barra, 24 bits.
pub fn leer_con_prefijo(t: &str) -> Option<([u8; 4], u32)> {
    let (ip, bits) = t.trim().split_once('/').unwrap_or((t.trim(), "24"));
    let bits: u32 = bits.parse().ok().filter(|b| (1..=32).contains(b))?;
    Some((leer_ip(ip)?, bits))
}

/// Direcciones separadas por espacios o comas.
pub fn leer_ips(t: &str) -> Option<Vec<[u8; 4]>> {
    t.split([' ', ',']).filter(|p| !p.is_empty()).map(leer_ip).collect()
}

/// El SHA-256 de un certificado: 64 cifras hexadecimales, con o sin `:`.
pub fn leer_huella(t: &str) -> Option<Vec<u8>> {
    let cifras: Vec<u8> = t.bytes().filter(|c| *c != b':' && !c.is_ascii_whitespace()).collect();
    if cifras.len() != 64 {
        return None;
    }
    let valor = |c: u8| (c as char).to_digit(16);
    cifras.chunks_exact(2).map(|p| Some((valor(p[0])? * 16 + valor(p[1])?) as u8)).collect()
}

fn tasa(t: u32) -> String {
    if t == 0 { String::from("no se sabe") } else { format!("{}.{} Mbit/s", t / 10, t % 10) }
}

/// Todo lo de la conexión, un renglón por dato.
pub fn detalles(e: &Estado) -> Vec<String> {
    let mut r = Vec::new();
    r.push(format!("Estado: {}", fase(e.fase)));
    if !e.ssid.is_empty() {
        r.push(format!("Red: {}", nombre(&e.ssid)));
        r.push(format!("Punto de acceso: {}", texto_mac(&e.bssid)));
        r.push(format!("Seguridad: {}", e.seguridad));
        r.push(format!("Canal: {} MHz ({}), ancho {} MHz", e.mhz, banda(e.mhz), e.ancho));
        r.push(format!("Señal: {} dBm, ruido {} dBm, calidad {}%", e.senal, e.ruido, e.calidad));
        r.push(format!("Velocidad de envío: {}; de recepción: {}", tasa(e.tasa_envio), tasa(e.tasa_recepcion)));
        if e.generacion != 0 {
            r.push(format!("802.11 generación {}, {} enlaces", e.generacion, e.enlaces));
        }
    }
    if e.fase == Fase::Conectada {
        r.push(format!("Conectada hace {} s{}", e.desde_s, if e.medida { "; red de datos medidos" } else { "" }));
        if e.direccion == [0; 4] {
            r.push(String::from("Dirección: todavía ninguna"));
        } else {
            r.push(format!("Dirección: {}/{}", texto_ip(&e.direccion), e.prefijo));
            r.push(format!("Puerta de enlace: {}", if e.puerta == [0; 4] { String::from("ninguna") } else { texto_ip(&e.puerta) }));
            let dns: Vec<String> = e.dns.iter().map(texto_ip).collect();
            r.push(format!("DNS: {}", if dns.is_empty() { String::from("ninguno") } else { dns.join(", ") }));
        }
    }
    if let Some(p) = &e.punto {
        r.push(format!(
            "Punto de acceso propio: «{}» en {} MHz, {} estaciones{}",
            nombre(&p.ssid),
            p.mhz,
            p.estaciones,
            if p.esperando { " (esperando canal)" } else { "" }
        ));
    }
    for (k, parte) in explicar(&e.fallo).split('\n').filter(|p| !p.is_empty()).enumerate() {
        r.push(if k == 0 { format!("Fallo: {}", parte) } else { String::from(parte) });
    }
    r
}
