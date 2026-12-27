//! El punto de acceso propio: su baliza, sus respuestas y lo que guarda para quien
//! duerme.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Baliza, Banda, Canal, Mac, Region, numero_de};

use crate::elementos::{capacidad, ext, extendida, extendidas, id, poner_elemento, poner_extendido};
use crate::trama::{DIFUSION, cabecera_gestion, gestion};
use crate::{capacidades::Propias, capacidades, mac_en, region, u16le, wmm};

/// El ancho y los dos centros de `VHT Operation`, en la forma nueva.
pub fn anchos_vht(c: &Canal) -> [u8; 3] {
    let n = |mhz: u16| ((mhz.saturating_sub(5000)) / 5) as u8;
    match c.ancho {
        Ancho::M80 => [1, n(c.centro), 0],
        Ancho::M80Mas80 => [1, n(c.centro), n(c.centro2)],
        // El primer centro es el del trozo de 80 donde está el primario.
        Ancho::M160 => [1, n(if c.primario < c.centro { c.centro - 40 } else { c.centro + 40 }), n(c.centro)],
        _ => [0, 0, 0],
    }
}

/// La red que se ofrece.
pub struct Red {
    pub interfaz: u8,
    pub ssid: Vec<u8>,
    pub oculto: bool,
    pub bssid: Mac,
    pub canal: Canal,
    pub region: Region,
    pub intervalo: u16,
    pub dtim: u8,
    pub propias: Propias,
    /// Los elementos RSN y RSNXE; vacío si es abierta.
    pub seguridad: Vec<u8>,
    pub uapsd: bool,
    /// Hay estaciones 802.11b, y las hay sin HT.
    pub con_b: bool,
    pub sin_ht: bool,
    pub color: u8,
}

impl Red {
    fn capacidad(&self) -> u16 {
        let mut c = capacidad::RED | capacidad::QOS;
        if !self.seguridad.is_empty() {
            c |= capacidad::PRIVADA;
        }
        if self.canal.banda == Banda::G2 {
            c |= capacidad::PREAMBULO_CORTO | capacidad::RANURA_CORTA;
        }
        if region::con_radar(&self.region, &self.canal) {
            c |= capacidad::ESPECTRO;
        }
        c
    }

    /// Las obligatorias: 1 a 11 Mbit/s en 2.4 GHz; 6, 12 y 24 en las demás.
    pub fn basicas(&self) -> u16 {
        let b = if self.canal.banda == Banda::G2 { 0x000f } else { 0x0150 };
        b & self.propias.tasas
    }

    pub fn tasas(&self) -> u16 {
        if self.canal.banda == Banda::G2 { self.propias.tasas } else { self.propias.tasas & 0x0ff0 }
    }

    /// El campo de modo de operación HT: qué protección hace falta.
    pub fn modo_ht(&self) -> u16 {
        if self.sin_ht { 0x0013 } else { 0 }
    }

    fn pais(&self) -> Vec<u8> {
        if self.region.pais == region::MUNDO {
            return Vec::new();
        }
        let mut c = Vec::from(self.region.pais);
        // En cualquier entorno.
        c.push(b' ');
        // Tríos: primer canal, cuántos seguidos y potencia.
        let mut trios: Vec<(u8, u8, i8)> = Vec::new();
        let paso = if self.canal.banda == Banda::G2 { 1 } else { 4 };
        for p in self.region.canales.iter().filter(|p| Banda::de_mhz(p.mhz) == Some(self.canal.banda)) {
            let Some(n) = numero_de(p.mhz) else { continue };
            match trios.last_mut() {
                Some(t) if t.2 == p.potencia_max && u16::from(t.0) + u16::from(t.1) * paso == u16::from(n) => t.1 += 1,
                _ => trios.push((n, 1, p.potencia_max)),
            }
        }
        for (n, k, p) in trios {
            c.extend_from_slice(&[n, k, p as u8]);
        }
        if c.len() % 2 != 0 {
            c.push(0);
        }
        let mut r = Vec::new();
        poner_elemento(&mut r, id::PAIS, &c);
        r
    }

    /// Lo que va antes del TIM y después, en la baliza; en la respuesta a la sonda y
    /// en la de la asociación va lo mismo sin él.
    fn partes(&self, ocultar: bool) -> (Vec<u8>, Vec<u8>) {
        let mut a = Vec::with_capacity(64);
        poner_elemento(&mut a, id::SSID, if ocultar { &[] } else { &self.ssid });
        let tasas = {
            let mut t = Vec::new();
            capacidades::poner_tasas(&mut t, self.tasas(), self.basicas());
            t
        };
        // Las primeras ocho van antes y las demás después.
        let corte = 2 + usize::from(*tasas.get(1).unwrap_or(&0));
        let (primeras, resto) = tasas.split_at_checked(corte).unwrap_or((&tasas[..], &[][..]));
        a.extend_from_slice(primeras);
        if self.canal.banda == Banda::G2 {
            poner_elemento(&mut a, id::CANAL_DS, &[self.canal.numero()]);
        }
        let mut d = self.pais();
        if self.canal.banda == Banda::G2 {
            // Que las OFDM se protejan de las 802.11b.
            poner_elemento(&mut d, id::ERP, &[if self.con_b { 0x03 } else { 0 }]);
        }
        d.extend_from_slice(resto);
        d.extend_from_slice(&self.seguridad);
        let mut c = Vec::new();
        self.propias.poner(&mut c);
        d.extend_from_slice(&c);
        self.operaciones(&mut d);
        let bits = [extendida::CAMBIO_CANAL, extendida::MODO_OPERACION];
        poner_elemento(&mut d, id::EXTENDIDAS, &extendidas(&bits));
        d.extend_from_slice(&wmm::de_punto(0, self.uapsd));
        (a, d)
    }

    fn operaciones(&self, d: &mut Vec<u8>) {
        let c = &self.canal;
        if self.propias.ht.is_some() {
            let mut o = [0u8; 22];
            o[0] = c.numero();
            if c.ancho.mhz() >= 40 {
                o[1] = 0x04 | if c.secundario_arriba() { 1 } else { 3 };
            }
            [o[2], o[3]] = self.modo_ht().to_le_bytes();
            poner_elemento(d, id::OPERACION_HT, &o);
        }
        if self.propias.vht.is_some() {
            let [a, b, e] = anchos_vht(c);
            // Lo menos que se pide: MCS 0 a 7 con un flujo.
            poner_elemento(d, id::OPERACION_VHT, &[a, b, e, 0xfc, 0xff]);
        }
        if self.propias.he.is_some() {
            poner_extendido(d, ext::OPERACION_HE, &self.operacion_he());
        }
        if self.propias.eht.is_some() {
            poner_extendido(d, ext::OPERACION_EHT, &self.operacion_eht());
        }
    }

    pub fn operacion_he(&self) -> Vec<u8> {
        // Umbral de RTS apagado y el color de la red.
        let mut p = 0x3ff0 | u32::from(self.color & 0x3f) << 24;
        if self.color == 0 {
            p |= 0x8000_0000;
        }
        let seis = self.canal.banda == Banda::G6;
        if seis {
            p |= 0x0002_0000;
        }
        let mut o = Vec::from(p.to_le_bytes());
        o.extend_from_slice(&[0xfc, 0xff]);
        if seis {
            let c = &self.canal;
            let n = |mhz: u16| (mhz.saturating_sub(5950) / 5) as u8;
            let (ancho, c0, c1) = match c.ancho.mhz() {
                20 => (0, c.numero(), 0),
                40 => (1, n(c.centro), 0),
                80 => (2, n(c.centro), 0),
                // Con 320 MHz aquí va el trozo de 160 del primario.
                _ => {
                    let c = crate::canales::reducir(c, Ancho::M160);
                    (3, n(if c.primario < c.centro { c.centro - 40 } else { c.centro + 40 }), n(c.centro))
                }
            };
            o.extend_from_slice(&[c.numero(), ancho, c0, c1, 6]);
        }
        o
    }

    pub fn operacion_eht(&self) -> Vec<u8> {
        let mut o = alloc::vec![0u8, 0x11, 0, 0, 0];
        let c = &self.canal;
        // Solo hace falta decir más que HE con 320 MHz.
        if c.ancho == Ancho::M320 {
            o[0] = 1;
            let n = |mhz: u16| (mhz.saturating_sub(5950) / 5) as u8;
            o.extend_from_slice(&[4, n(if c.primario < c.centro { c.centro - 80 } else { c.centro + 80 }), n(c.centro)]);
        }
        o
    }

    fn fijos(&self, subtipo: u8, a: &Mac) -> Vec<u8> {
        let mut t = cabecera_gestion(subtipo, a, &self.bssid, &self.bssid);
        // La marca de tiempo la pone el chip.
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&self.intervalo.to_le_bytes());
        t.extend_from_slice(&self.capacidad().to_le_bytes());
        t
    }

    /// La baliza. `cambio`: el anuncio de un cambio de canal y dónde va su cuenta.
    pub fn baliza(&self, cambio: Option<(Vec<u8>, usize)>) -> Baliza {
        let (antes, despues) = self.partes(self.oculto);
        let mut cabeza = self.fijos(gestion::BALIZA, &DIFUSION);
        cabeza.extend_from_slice(&antes);
        let mut cola = Vec::new();
        let mut cuenta_cambio = None;
        if let Some((e, en)) = cambio {
            cuenta_cambio = u16::try_from(en).ok();
            cola = e;
        }
        cola.extend_from_slice(&despues);
        Baliza {
            interfaz: self.interfaz,
            enlace: 0,
            cabeza,
            cola,
            respuesta_sonda: self.respuesta_sonda(&DIFUSION),
            intervalo: self.intervalo,
            dtim: self.dtim,
            cuenta_cambio,
        }
    }

    pub fn respuesta_sonda(&self, a: &Mac) -> Vec<u8> {
        let (antes, despues) = self.partes(false);
        let mut t = self.fijos(gestion::RESPUESTA_SONDA, a);
        t.extend_from_slice(&antes);
        t.extend_from_slice(&despues);
        t
    }

    /// La respuesta a una petición de asociación. `extra`: OWE y otros.
    pub fn respuesta(&self, a: &Mac, reasociacion: bool, estado: u16, aid: u16, extra: &[u8]) -> Vec<u8> {
        let subtipo = if reasociacion { gestion::RESPUESTA_REASOCIACION } else { gestion::RESPUESTA_ASOCIACION };
        let mut t = cabecera_gestion(subtipo, a, &self.bssid, &self.bssid);
        t.extend_from_slice(&self.capacidad().to_le_bytes());
        t.extend_from_slice(&estado.to_le_bytes());
        t.extend_from_slice(&(aid | 0xc000).to_le_bytes());
        capacidades::poner_tasas(&mut t, self.tasas(), self.basicas());
        if estado == 0 {
            t.extend_from_slice(extra);
            self.propias.poner(&mut t);
            self.operaciones(&mut t);
            poner_elemento(&mut t, id::EXTENDIDAS, &extendidas(&[extendida::CAMBIO_CANAL, extendida::MODO_OPERACION]));
            t.extend_from_slice(&wmm::de_punto(0, self.uapsd));
        } else {
            t.extend_from_slice(extra);
        }
        t
    }
}

/// Una petición de asociación recibida.
pub struct Peticion<'a> {
    pub capacidad: u16,
    pub escucha: u16,
    pub anterior: Option<Mac>,
    pub elementos: &'a [u8],
}

pub fn leer_peticion(cuerpo: &[u8], reasociacion: bool) -> Option<Peticion<'_>> {
    let anterior = if reasociacion { Some(mac_en(cuerpo, 4)?) } else { None };
    Some(Peticion {
        capacidad: u16le(cuerpo, 0)?,
        escucha: u16le(cuerpo, 2)?,
        anterior,
        elementos: cuerpo.get(if reasociacion { 10 } else { 4 }..)?,
    })
}

/// Lo que se guarda para una estación dormida, o para el grupo.
#[derive(Default)]
pub struct Guardadas {
    tramas: VecDeque<(Vec<u8>, i64)>,
    pub perdidas: u64,
}

const MAX_GUARDADAS: usize = 128;
const VIDA: i64 = 10_000_000_000;

impl Guardadas {
    /// Guarda una Ethernet; si no cabe, sale la más vieja. `true` si es la primera.
    pub fn poner(&mut self, trama: Vec<u8>, ahora: i64) -> bool {
        if self.tramas.len() >= MAX_GUARDADAS {
            self.tramas.pop_front();
            self.perdidas += 1;
        }
        self.tramas.push_back((trama, ahora));
        self.tramas.len() == 1
    }

    pub fn sacar(&mut self) -> Option<Vec<u8>> {
        self.tramas.pop_front().map(|t| t.0)
    }

    pub fn vacia(&self) -> bool {
        self.tramas.is_empty()
    }

    /// Tira las viejas. `true` si con eso quedó vacía.
    pub fn vencer(&mut self, ahora: i64) -> bool {
        let antes = self.tramas.len();
        while self.tramas.front().is_some_and(|t| ahora.saturating_sub(t.1) > VIDA) {
            self.tramas.pop_front();
            self.perdidas += 1;
        }
        antes != 0 && self.tramas.is_empty()
    }
}
