//! Lo que se le dice a un cliente: las redes a la vista y la tarjeta.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::wifi::{Akm, Banda, sabe};
use wifi_80211::elementos::{elemento, elemento_extendido, ext, id};
use wifi_80211::red::Red;

use crate::protocolo::{Clase, RedVista, Tarjeta};
use crate::radio::Radio;

/// Lo más que cabe en una contestación.
const MAX_REDES: usize = 256;

/// El número con que se vende: 4 es 802.11n, 5 ac, 6 ax y 7 be. `he` y `eht`: si
/// además los usa este lado.
pub fn generacion(elementos: &[u8], he: bool, eht: bool) -> u32 {
    if eht && elemento_extendido(elementos, ext::EHT).is_some() {
        7
    } else if he && elemento_extendido(elementos, ext::HE).is_some() {
        6
    } else if elemento(elementos, id::VHT).is_some() {
        5
    } else if elemento(elementos, id::HT).is_some() {
        4
    } else {
        0
    }
}

pub fn clase_de(r: &Red) -> Clase {
    let s = &r.seguridad;
    let mut akms: Vec<Akm> = Vec::new();
    for o in [&s.rsn, &s.wpa].into_iter().flatten() {
        akms.extend_from_slice(&o.akms);
    }
    if akms.is_empty() {
        return if s.privada && s.rsn.is_none() && s.wpa.is_none() { Clase::Wep } else { Clase::Abierta };
    }
    if akms.iter().any(|a| !a.es_dot1x() && *a != Akm::Owe) {
        Clase::Personal
    } else if akms.iter().any(|a| a.es_dot1x()) {
        Clase::Empresa
    } else {
        Clase::Abierta
    }
}

impl Radio {
    /// Las redes a la vista, la conectada primero y las demás por lo bien que se oyen.
    pub fn redes(&self) -> Vec<RedVista> {
        let guardadas = self.guardadas.borrow();
        let conectada = self.union.as_ref().filter(|u| u.conectada());
        let mut v: Vec<RedVista> = Vec::new();
        for r in self.tabla.redes.iter().filter(|r| !r.ssid.is_empty()) {
            let clase = clase_de(r);
            let suya = conectada.is_some_and(|u| u.perfil.ssid == r.ssid && u.perfil.clase == clase);
            let vista = RedVista {
                ssid: r.ssid.clone(),
                clase,
                seguridad: String::from(r.seguridad.texto()),
                calidad: u32::from(r.calidad()),
                senal: i32::from(r.senal),
                mhz: u32::from(r.canal.primario),
                ancho: u32::from(r.canal.ancho.mhz()),
                bssid: r.bssid,
                generacion: generacion(&r.elementos, true, true),
                puntos: 1,
                guardada: guardadas.cual(&r.ssid, clase).map_or(0, |g| g.id),
                conectada: suya,
            };
            match v.iter_mut().find(|x| x.ssid == vista.ssid && x.clase == clase) {
                Some(x) => {
                    let puntos = x.puntos + 1;
                    if vista.senal > x.senal {
                        *x = vista;
                    }
                    x.puntos = puntos;
                }
                None => v.push(vista),
            }
        }
        v.sort_by_key(|x| (!x.conectada, core::cmp::Reverse(x.senal)));
        v.truncate(MAX_REDES);
        v
    }

    /// Lo de la tarjeta que sabe la radio; el resto lo llena el servicio.
    pub fn tarjeta(&self) -> Tarjeta {
        let bit = |b: Banda| match b {
            Banda::G2 => 1,
            Banda::G5 => 2,
            Banda::G6 => 4,
        };
        Tarjeta {
            chip: self.chip.chip(),
            mac: self.mac,
            lista: true,
            encendida: self.encendida,
            interruptor: self.interruptor,
            bandas: self.caps.bandas.iter().fold(0, |m, b| m | bit(b.banda)),
            punto_acceso: self.sabe(sabe::PUNTO_ACCESO),
            monitor: self.sabe(sabe::MONITOR),
            pais: String::from_utf8_lossy(&self.region.pais).into_owned(),
            ..Tarjeta::default()
        }
    }
}
