//! Lo que un punto dice en sus balizas y el servicio no pasa: hasta cuánta potencia
//! deja usar en 6 GHz y cómo competir por el aire tras un envío en grupo
//! (MU-EDCA). Se guarda lo último oído de cada punto: el enlace se arma con eso.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Banda, Canal, Modo};
use intel_wifi::Arma;

use crate::chip::{CAMBIAR, Chip};
use crate::enlaces::parte;

const POTENCIAS: u8 = 195;
const EXTENDIDO: u8 = 255;
const MU_EDCA: u8 = 38;

/// Puntos que se recuerdan: los de una búsqueda grande.
const PUNTOS: usize = 96;

/// Sin límite, en la orden y en el elemento.
const LIBRE: i8 = 127;

/// Lo último que dijo un punto.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dicho {
    pub mac: [u8; 6],
    /// Sus elementos de potencia, sin identificador ni largo.
    pub potencias: Vec<Vec<u8>>,
    pub mu_edca: Option<[u8; 13]>,
}

impl Dicho {
    /// De una baliza o de la respuesta a un sondeo, con su cabecera.
    fn de(t: &[u8], banda: Banda) -> Option<Dicho> {
        let mut d = Dicho { mac: t.get(10..16)?.try_into().ok()?, ..Dicho::default() };
        let mut resto = t.get(36..)?;
        while let [id, largo, cola @ ..] = resto {
            let Some((c, sigue)) = cola.split_at_checked(usize::from(*largo)) else { break };
            match (*id, c) {
                (POTENCIAS, _) if banda == Banda::G6 && d.potencias.len() < 8 => d.potencias.push(c.to_vec()),
                (EXTENDIDO, [MU_EDCA, p @ ..]) => d.mu_edca = p.first_chunk::<13>().copied(),
                _ => {}
            }
            resto = sigue;
        }
        Some(d)
    }
}

/// Los límites de un enlace en medios dBm: el total de cada ancho, y por MHz en
/// cada canal de 20, desde el más bajo del que se usa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limites {
    pub total: [i8; 5],
    pub por_mhz: [i8; 16],
}

impl Limites {
    const LIBRES: Limites = Limites { total: [LIBRE; 5], por_mhz: [LIBRE; 16] };

    /// Suma lo que dice un elemento; de varios rige el menor. Los de equipos
    /// subordinados (categoría 1) no son para esta estación.
    fn sumar(&mut self, c: &[u8], usado: &Canal, red: (u16, u16)) {
        let [info, valores @ ..] = c else { return };
        let (n, clase) = (usize::from(info & 7), info >> 3 & 7);
        if info >> 6 != 0 {
            return;
        }
        match clase {
            // Total, el del punto y el que manda la norma: un valor por ancho.
            0 | 2 if n <= 3 && valores.len() > n => {
                let cuantos = if n == 3 { 5 } else { n + 1 };
                for (a, v) in self.total.iter_mut().zip(valores.iter().take(cuantos)) {
                    *a = (*a).min(*v as i8);
                }
            }
            1 | 3 if n == 0 => {
                let Some(v) = valores.first() else { return };
                self.por_mhz.iter_mut().for_each(|a| *a = (*a).min(*v as i8));
            }
            1 | 3 if n <= 4 => {
                let n = 1usize << (n - 1);
                let Some((primeros, mas)) = valores.split_at_checked(n) else { return };
                // Los demás canales, si los hay, van aparte con su cuenta.
                let otros: &[u8] = match mas {
                    [k, v @ ..] => v.get(..usize::from(k & 0xf).min(16 - n)).unwrap_or(v),
                    [] => &[],
                };
                // Los primeros son el tramo de `n` canales donde está el primario; los
                // otros rodean ese tramo, del más bajo al más alto.
                let (bajo, alto) = red;
                let lugar = |mhz: u16| usize::from(mhz.saturating_sub(bajo) / 20);
                let desde = if usize::from(alto.saturating_sub(bajo) / 20) <= n { 0 } else { lugar(usado.primario) / n * n };
                let propio = usado.bordes().0;
                for (i, a) in self.por_mhz.iter_mut().enumerate().take(usize::from(usado.ancho.mhz() / 20)) {
                    let mhz = propio.saturating_add(10 + 20 * i as u16);
                    if mhz < bajo || mhz > alto {
                        continue;
                    }
                    let p = lugar(mhz);
                    let v = if p < desde {
                        otros.get(p)
                    } else if p < desde + n {
                        primeros.get(p - desde)
                    } else {
                        otros.get(p - n)
                    };
                    if let Some(v) = v {
                        *a = (*a).min(*v as i8);
                    }
                }
            }
            _ => {}
        }
    }
}

/// La información de 6 GHz de un `HE Operation`: primario, control, los dos
/// centros y la tasa mínima.
fn de_6ghz(he: &[u8]) -> Option<&[u8]> {
    let p = u32::from_le_bytes([*he.first()?, *he.get(1)?, *he.get(2)?, 0]);
    if p & 1 << 17 == 0 {
        return None;
    }
    let en = 6 + if p & 1 << 14 != 0 { 3 } else { 0 } + if p & 1 << 15 != 0 { 1 } else { 0 };
    he.get(en..en + 5)
}

/// Los bordes en MHz de todo el canal de una red de 6 GHz, que puede ser más ancho
/// que el que se usa.
fn bordes_red(he: &[u8], eht: &[u8], usado: &Canal) -> (u16, u16) {
    let de = |ancho: u8, c0: u8, c1: u8| {
        let (medio, centro) = match ancho {
            0 => (10, c0),
            1 => (20, c0),
            2 => (40, c0),
            3 => (80, c1),
            4 => (160, c1),
            _ => return None,
        };
        let centro = 5950 + 5 * u16::from(centro);
        let bordes = (centro - medio, centro + medio);
        (bordes.0 <= usado.primario && usado.primario <= bordes.1).then_some(bordes)
    };
    // Con información de EHT, manda ella: la de HE solo llega a 160 MHz.
    let ancha = match eht {
        [p, _, _, _, _, control, c0, c1, ..] if p & 1 != 0 => de(control & 7, *c0, *c1),
        _ => None,
    };
    ancha
        .or_else(|| match de_6ghz(he) {
            Some([_, control, c0, c1, _]) => de(control & 3, *c0, *c1),
            _ => None,
        })
        .unwrap_or(usado.bordes())
}

impl Chip {
    /// Mira una baliza o la respuesta a un sondeo. Si es del punto en uso y cambió
    /// algo, se lo dice al firmware.
    pub fn oir_dicho(&mut self, t: &[u8], banda: Banda) {
        let Some(d) = Dicho::de(t, banda) else { return };
        let mac = d.mac;
        let (potencias, mu) = match self.dichos.iter().position(|v| v.mac == mac) {
            Some(n) if self.dichos[n] == d => return,
            Some(n) => {
                let antes = self.dichos.remove(n);
                (antes.potencias != d.potencias, antes.mu_edca != d.mu_edca)
            }
            None => (!d.potencias.is_empty(), d.mu_edca.is_some()),
        };
        // El más viejo deja su lugar, salvo que sea uno en uso.
        if self.dichos.len() >= PUNTOS
            && let Some(n) = self.dichos.iter().position(|v| !self.en_uso(&v.mac))
        {
            self.dichos.remove(n);
        }
        self.dichos.push(d);
        for i in 0..self.interfaces.len() {
            if self.interfaces[i].i.modo != Modo::Estacion {
                continue;
            }
            for e in 0..self.interfaces[i].enlaces.len() {
                let l = &self.interfaces[i].enlaces[e];
                if !l.activo || l.datos.bssid != mac && l.datos.bssid_transmisor != mac {
                    continue;
                }
                let mut r = Ok(());
                if potencias {
                    r = self.limitar_6ghz(i, e);
                }
                if mu && r.is_ok() && self.nuevo() && self.interfaces[i].asociada() {
                    r = self.mandar_enlace(i, e, CAMBIAR, parte::HE);
                }
                if let Err(f) = r {
                    self.diario.avisar(alloc::format!("aplicar lo que cambió el punto en su baliza: {}", f));
                }
            }
        }
    }

    fn en_uso(&self, mac: &[u8; 6]) -> bool {
        self.interfaces.iter().flat_map(|x| &x.enlaces).any(|l| l.datos.bssid == *mac || l.datos.bssid_transmisor == *mac)
    }

    /// Lo que dijo el punto de un enlace. Un BSSID que no manda baliza propia se
    /// rige por la del que lo anuncia.
    pub fn dicho(&self, i: usize, e: usize) -> Option<&Dicho> {
        let d = &self.interfaces[i].enlaces[e].datos;
        let de = |mac: [u8; 6]| self.dichos.iter().find(|v| v.mac == mac);
        de(d.bssid).or_else(|| de(d.bssid_transmisor).filter(|_| d.bssid_total != 0))
    }

    /// Las cuatro reglas de MU-EDCA de un enlace como las quiere el firmware: fondo,
    /// normal, video y voz, con ventana mínima y máxima, espera y duración.
    pub fn mu_edca(&self, i: usize, e: usize) -> Option<[[u16; 4]; 4]> {
        if self.interfaces[i].i.modo != Modo::Estacion {
            return None;
        }
        let p = self.dicho(i, e)?.mu_edca?;
        // En el aire: la cuenta y luego normal, fondo, video y voz.
        Some([4, 1, 7, 10].map(|n| [p[n + 1] & 0xf, p[n + 1] >> 4, p[n] & 0xf, p[n + 2]].map(u16::from)))
    }

    /// `AP_TX_POWER_CONSTRAINTS`: en 6 GHz el límite depende de qué clase de punto
    /// sea y de lo que él mande.
    pub fn limitar_6ghz(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        let Some(canal) = self.canal_de(i, e).filter(|c| c.banda == Banda::G6) else { return Ok(()) };
        if !self.nuevo() || self.v(4, 0x0c, 0) == 0 {
            return Ok(());
        }
        let l = &self.interfaces[i].enlaces[e];
        let mut limites = Limites::LIBRES;
        let clase = match self.interfaces[i].i.modo {
            // De potencia muy baja, que vale en todos lados, y sin pasar de la región.
            Modo::PuntoAcceso => {
                // En cero, el servicio todavía no lo dijo.
                if l.datos.potencia > 0 {
                    limites.total = [l.datos.potencia.saturating_mul(2); 5];
                }
                2
            }
            Modo::Estacion => {
                let clase = match de_6ghz(&l.datos.operacion_he).map(|o| o[1] >> 3 & 7) {
                    Some(0 | 3) => 0,
                    Some(1 | 4) => 1,
                    Some(2) => 2,
                    _ => return Ok(()),
                };
                let red = bordes_red(&l.datos.operacion_he, &l.datos.operacion_eht, &canal);
                if let Some(d) = self.dicho(i, e) {
                    d.potencias.iter().for_each(|c| limites.sumar(c, &canal, red));
                }
                clase
            }
            Modo::Monitor => return Ok(()),
        };
        let mut a = Arma::nueva();
        a.h(u16::from(l.fw)).h(clase);
        for v in limites.total.iter().chain(&limites.por_mhz) {
            a.b(*v as u8);
        }
        a.ceros(3);
        self.orden(4, 0x0c, &a).map(drop)
    }
}
