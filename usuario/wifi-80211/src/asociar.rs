//! Las tramas de entrar y salir de una red: sondas, autenticación, asociación y
//! desconexión.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Canal, Mac};

use crate::elementos::{capacidad, extendida, extendidas, id, poner_elemento};
use crate::trama::{Cabecera, DIFUSION, cabecera_gestion, gestion};
use crate::{canales, capacidades, u16le};

/// Algoritmos de autenticación.
pub mod algoritmo {
    pub const ABIERTA: u16 = 0;
    pub const CLAVE_COMPARTIDA: u16 = 1;
    pub const TRANSICION: u16 = 2;
    pub const SAE: u16 = 3;
}

/// Una sonda por un nombre (vacío: todas).
pub fn sonda(propia: &Mac, bssid: &Mac, ssid: &[u8], c: &capacidades::Propias, canal: &Canal, extra: &[u8]) -> Vec<u8> {
    let mut t = cabecera_gestion(gestion::PETICION_SONDA, bssid, propia, bssid);
    poner_elemento(&mut t, id::SSID, ssid);
    // En 2.4 GHz las tasas de 802.11b van primero; en las demás no existen.
    let tasas = if canal.banda == Banda::G2 { c.tasas } else { c.tasas & 0xff0 };
    capacidades::poner_tasas(&mut t, tasas, 0);
    if canal.banda == Banda::G2 {
        poner_elemento(&mut t, id::CANAL_DS, &[canal.numero()]);
    }
    c.poner(&mut t);
    t.extend_from_slice(extra);
    t
}

/// Una trama de autenticación. `elementos` va tras el cuerpo fijo.
pub fn autenticacion(a: &Mac, propia: &Mac, bssid: &Mac, algoritmo: u16, paso: u16, estado: u16, elementos: &[u8]) -> Vec<u8> {
    let mut t = cabecera_gestion(gestion::AUTENTICACION, a, propia, bssid);
    for v in [algoritmo, paso, estado] {
        t.extend_from_slice(&v.to_le_bytes());
    }
    t.extend_from_slice(elementos);
    t
}

pub struct Autenticacion<'a> {
    pub algoritmo: u16,
    pub paso: u16,
    pub estado: u16,
    pub resto: &'a [u8],
}

pub fn leer_autenticacion(cuerpo: &[u8]) -> Option<Autenticacion<'_>> {
    Some(Autenticacion { algoritmo: u16le(cuerpo, 0)?, paso: u16le(cuerpo, 2)?, estado: u16le(cuerpo, 4)?, resto: cuerpo.get(6..)? })
}

/// Lo que se pide al asociarse.
pub struct Peticion<'a> {
    pub propia: Mac,
    pub bssid: Mac,
    pub ssid: &'a [u8],
    /// El punto del que se viene: lo vuelve reasociación.
    pub anterior: Option<Mac>,
    pub canal: Canal,
    pub propias: &'a capacidades::Propias,
    /// Tasas que tiene la red (solo se ofrecen las comunes).
    pub tasas_red: u16,
    pub escucha: u16,
    pub wmm: bool,
    pub uapsd: u8,
    pub por_servicio: u8,
    /// dBm que alcanza a transmitir en este canal.
    pub potencia: i8,
    /// Los canales de la misma banda que se pueden usar (MHz), si la red gobierna
    /// el espectro.
    pub canales: Vec<u16>,
    pub espectro: bool,
    pub twt: bool,
    /// RSN o WPA con el RSNXE, OWE, MDE y FTE ya armados.
    pub seguridad: &'a [u8],
}

/// Bits del campo de capacidades que se anuncian.
fn capacidad_propia(privada: bool, banda: Banda, espectro: bool, wmm: bool) -> u16 {
    let mut c = capacidad::RED | capacidad::MEDIDAS;
    if privada {
        c |= capacidad::PRIVADA;
    }
    if banda == Banda::G2 {
        c |= capacidad::PREAMBULO_CORTO | capacidad::RANURA_CORTA;
    }
    if espectro {
        c |= capacidad::ESPECTRO;
    }
    if wmm {
        c |= capacidad::QOS;
    }
    c
}

impl Peticion<'_> {
    pub fn capacidad(&self, privada: bool) -> u16 {
        capacidad_propia(privada, self.canal.banda, self.espectro, self.wmm)
    }

    /// Los elementos, sin los de varios enlaces.
    pub fn elementos(&self) -> Vec<u8> {
        let mut e = Vec::with_capacity(512);
        poner_elemento(&mut e, id::SSID, self.ssid);
        self.de_radio(&mut e, false);
        if self.espectro {
            poner_elemento(&mut e, id::POTENCIA, &[0, self.potencia as u8]);
            // Primer canal y cuántos hay seguidos, de cuatro en cuatro.
            let lista: Vec<u8> = self
                .canales
                .iter()
                .filter_map(|m| controlador::familias::wifi::numero_de(*m))
                .flat_map(|n| [n, 1])
                .collect();
            if !lista.is_empty() && lista.len() <= 254 {
                poner_elemento(&mut e, id::CANALES, &lista);
            }
        }
        e.extend_from_slice(self.seguridad);
        poner_elemento(&mut e, id::CLASES, &canales::clases(&self.canal, &self.canales));
        // Informes de vecinos y de balizas: pasivos, activos y de lo ya oído.
        poner_elemento(&mut e, id::MEDIDAS_RADIO, &[0x72, 0, 0, 0, 0]);
        let mut bits = alloc::vec![extendida::CAMBIO_CANAL, extendida::TRANSICION, extendida::VARIOS_BSSID, extendida::MODO_OPERACION];
        if self.twt {
            bits.push(extendida::PIDE_TWT);
        }
        poner_elemento(&mut e, id::EXTENDIDAS, &extendidas(&bits));
        self.propias.poner(&mut e);
        if self.wmm {
            e.extend_from_slice(&crate::wmm::informacion(self.uapsd, self.por_servicio));
        }
        e
    }

    /// Las tasas y, para el perfil de un enlace, las capacidades.
    pub fn de_radio(&self, e: &mut Vec<u8>, capacidades: bool) {
        capacidades::poner_tasas(e, self.propias.tasas & self.tasas_red, 0);
        if capacidades {
            self.propias.poner(e);
        }
    }

    pub fn trama(&self, privada: bool, elementos: &[u8]) -> Vec<u8> {
        let subtipo = if self.anterior.is_some() { gestion::PETICION_REASOCIACION } else { gestion::PETICION_ASOCIACION };
        let mut t = cabecera_gestion(subtipo, &self.bssid, &self.propia, &self.bssid);
        t.extend_from_slice(&self.capacidad(privada).to_le_bytes());
        t.extend_from_slice(&self.escucha.to_le_bytes());
        if let Some(a) = self.anterior {
            t.extend_from_slice(&a);
        }
        t.extend_from_slice(elementos);
        t
    }
}

pub struct Respuesta<'a> {
    pub capacidad: u16,
    pub estado: u16,
    pub aid: u16,
    pub elementos: &'a [u8],
}

pub fn leer_respuesta(cuerpo: &[u8]) -> Option<Respuesta<'_>> {
    Some(Respuesta { capacidad: u16le(cuerpo, 0)?, estado: u16le(cuerpo, 2)?, aid: u16le(cuerpo, 4)? & 0x3fff, elementos: cuerpo.get(6..)? })
}

/// Cuánto pide esperar el punto antes de reintentar, en unidades de 1024 µs (el
/// elemento de plazo, tipo 3), con el estado 30.
pub fn volver_en(elementos: &[u8]) -> Option<u32> {
    match crate::elementos::elemento(elementos, id::PLAZO)? {
        &[3, a, b, c, d, ..] => Some(u32::from_le_bytes([a, b, c, d])),
        _ => None,
    }
}

/// Una despedida: desautenticación o disociación.
pub fn despedida(subtipo: u8, a: &Mac, propia: &Mac, bssid: &Mac, motivo: u16) -> Vec<u8> {
    let mut t = cabecera_gestion(subtipo, a, propia, bssid);
    t.extend_from_slice(&motivo.to_le_bytes());
    t
}

pub fn motivo_de(cuerpo: &[u8]) -> u16 {
    u16le(cuerpo, 0).unwrap_or(1)
}

/// Una sonda recibida: el nombre por el que pregunta y si es para todos.
pub fn leer_sonda<'a>(c: &Cabecera, cuerpo: &'a [u8]) -> Option<(&'a [u8], bool)> {
    Some((crate::elementos::elemento(cuerpo, id::SSID)?, c.a1 == DIFUSION))
}

pub mod estado {
    pub const BIEN: u16 = 0;
    pub const FALLO: u16 = 1;
    pub const NO_ADMITIDAS: u16 = 10;
    pub const ALGORITMO: u16 = 13;
    pub const RETO: u16 = 15;
    pub const LLENO: u16 = 17;
    pub const TASAS: u16 = 18;
    pub const VUELVA: u16 = 30;
    pub const ELEMENTO: u16 = 40;
    pub const PMKID: u16 = 53;
}

pub mod motivo {
    pub const SIN_DETALLE: u16 = 1;
    pub const AUTENTICACION: u16 = 2;
    pub const SE_VA: u16 = 3;
    pub const INACTIVA: u16 = 4;
    pub const SIN_AUTENTICAR: u16 = 6;
    pub const SIN_ASOCIAR: u16 = 7;
    pub const SALE: u16 = 8;
    pub const MIC: u16 = 14;
    pub const CUATRO_VIAS: u16 = 15;
    pub const DOT1X: u16 = 23;
}

/// Lo que quiere decir un estado, para enseñarlo.
pub fn texto_estado(e: u16) -> String {
    let t = match e {
        0 => "bien",
        1 => "el punto rechazó la conexión sin decir por qué",
        10 => "el punto pide capacidades que este equipo no tiene",
        11 => "el punto no reconoce la conexión anterior",
        12 => "el punto rechazó la asociación por una razón ajena a la norma",
        13 => "el punto no admite esa forma de autenticarse",
        14 => "la autenticación llegó fuera de orden",
        15 => "la contraseña no es correcta",
        16 => "el punto se cansó de esperar la autenticación",
        17 => "el punto está lleno",
        18 => "el equipo no admite las tasas que exige el punto",
        30 => "el punto pide intentarlo más tarde",
        31 => "el punto exige proteger las tramas de gestión",
        33 => "el punto no tiene capacidad libre",
        34 => "el punto no oye bien a este equipo",
        37 => "el punto declinó la petición",
        40 => "el punto no aceptó un elemento de la petición",
        41 => "el punto no admite el cifrado de grupo pedido",
        42 => "el punto no admite el cifrado pedido",
        43 => "el punto no admite el método de claves pedido",
        44 => "el punto no admite la versión de RSN pedida",
        45 => "el punto no acepta las capacidades de RSN pedidas",
        46 => "el punto rechazó el cifrado por su política",
        53 => "el punto no reconoce la clave guardada",
        72 => "el punto no aceptó el elemento RSN",
        76 => "el punto pide una ficha contra saturación",
        77 => "el punto no admite el grupo de la clave",
        104 => "la red exige capacidades VHT",
        123 => "el punto no conoce el identificador de la contraseña",
        124 => "la red exige capacidades HE",
        135 => "la red exige capacidades EHT",
        _ => return alloc::format!("el punto contestó con el estado {}", e),
    };
    alloc::format!("{} (estado {})", t, e)
}

pub fn texto_motivo(m: u16) -> String {
    let t = match m {
        1 => "sin detalle",
        2 => "la autenticación anterior ya no vale",
        3 => "el punto se apaga o se va",
        4 => "por inactividad",
        5 => "el punto no puede con más estaciones",
        6 => "el punto no tenía autenticado a este equipo",
        7 => "el punto no tenía asociado a este equipo",
        8 => "la estación se fue",
        9 => "se pidió asociación sin autenticar",
        13 => "un elemento no era válido",
        14 => "falló el MIC de las tramas",
        15 => "el saludo de 4 vías se venció (suele ser la contraseña)",
        16 => "el cambio de la clave de grupo se venció",
        17 => "los elementos del saludo no son los de la asociación",
        23 => "falló la identificación 802.1X",
        24 => "el cifrado no cumple la política de la red",
        34 => "se perdían demasiadas tramas",
        _ => return alloc::format!("motivo {}", m),
    };
    alloc::format!("{} (motivo {})", t, m)
}
