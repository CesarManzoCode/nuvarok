//! Lo que comparten los módulos de Ethernet de centro de datos y de nube
//! (`ctl-red-mlx4`, `ctl-red-mlx5`, `ctl-red-ena`, `ctl-red-gve`): mirar las
//! cabeceras de una trama por enviar, comprobar lo que pide el servicio,
//! direcciones MAC, reparto RSS y la vigilancia de colas colgadas.
//!
//! No toca ningún aparato.

#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::red::{Capacidades, Envio, ErrorTx};

/// Cabecera Ethernet sin etiqueta.
pub const ETH: usize = 14;
/// Lo que ocupa una etiqueta de VLAN.
pub const ETIQUETA: usize = 4;
/// Tramas que se entregan como mucho en una llamada a `atender`.
pub const TRAMAS_POR_VUELTA: usize = 256;

/// La capa 3 de una trama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Red {
    Ipv4,
    Ipv6,
    Otra,
}

/// Dónde empieza cada cabecera de una trama.
#[derive(Clone, Copy, Debug)]
pub struct Cabeceras {
    pub red: Red,
    /// Comienzo de la cabecera IP (14, o más con etiquetas).
    pub l3: usize,
    /// Comienzo de TCP o UDP; 0 si no se reconoce ninguno.
    pub l4: usize,
    /// 6 TCP, 17 UDP; 0 si no es ninguno o es un fragmento.
    pub protocolo: u8,
    /// Comienzo de los datos de TCP o UDP; 0 si no se reconocen.
    pub datos: usize,
    /// La trama lleva una etiqueta de VLAN en sus bytes.
    pub etiquetada: bool,
}

fn be16(d: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(en)?, *d.get(en.checked_add(1)?)?]))
}

/// Mira las cabeceras de `d`. Nunca falla: lo que no reconoce queda en cero.
pub fn analizar(d: &[u8]) -> Cabeceras {
    let mut c = Cabeceras { red: Red::Otra, l3: ETH, l4: 0, protocolo: 0, datos: 0, etiquetada: false };
    let Some(mut tipo) = be16(d, 12) else { return c };
    for _ in 0..2 {
        if tipo != 0x8100 && tipo != 0x88a8 {
            break;
        }
        c.etiquetada = true;
        let Some(t) = be16(d, c.l3 + 2) else { return c };
        tipo = t;
        c.l3 += ETIQUETA;
    }
    let (protocolo, l4) = match tipo {
        0x0800 => {
            let Some(&primero) = d.get(c.l3) else { return c };
            let largo = usize::from(primero & 0x0f) * 4;
            if primero >> 4 != 4 || largo < 20 || d.len() < c.l3 + largo {
                return c;
            }
            c.red = Red::Ipv4;
            // Un fragmento no tiene una cabecera de capa 4 que el chip pueda usar.
            if be16(d, c.l3 + 6).is_none_or(|f| f & 0x3fff != 0) {
                return c;
            }
            (d[c.l3 + 9], c.l3 + largo)
        }
        0x86dd => {
            if d.len() < c.l3 + 40 {
                return c;
            }
            c.red = Red::Ipv6;
            let mut siguiente = d[c.l3 + 6];
            let mut en = c.l3 + 40;
            // Cabeceras de extensión: salto a salto, encaminamiento y destino.
            for _ in 0..8 {
                if !matches!(siguiente, 0 | 43 | 60) {
                    break;
                }
                let (Some(&s), Some(&l)) = (d.get(en), d.get(en + 1)) else { return c };
                siguiente = s;
                en += (usize::from(l) + 1) * 8;
            }
            (siguiente, en)
        }
        _ => return c,
    };
    let largo = match protocolo {
        6 => match d.get(l4.saturating_add(12)) {
            Some(&b) if (b >> 4) >= 5 => usize::from(b >> 4) * 4,
            _ => return c,
        },
        17 => 8,
        _ => return c,
    };
    if d.len() < l4.saturating_add(largo) {
        return c;
    }
    c.protocolo = protocolo;
    c.l4 = l4;
    c.datos = l4 + largo;
    c
}

/// Comprueba que lo que pide `envio` esté en las capacidades y que sus
/// desplazamientos caigan dentro de la trama. Devuelve sus cabeceras.
pub fn revisar_envio(envio: &Envio<'_>, capacidades: &Capacidades, mtu: u16) -> Result<Cabeceras, ErrorTx> {
    let d = envio.datos;
    if d.len() < ETH {
        return Err(ErrorTx::Medida);
    }
    if envio.cola >= capacidades.colas_envio || (envio.vlan.is_some() && !capacidades.vlan) {
        return Err(ErrorTx::NoSoportado);
    }
    let cabeceras = analizar(d);
    if let Some(s) = envio.suma {
        let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
        if !capacidades.suma_envio {
            return Err(ErrorTx::NoSoportado);
        }
        if desde < ETH || desde >= d.len() || lugar < desde || lugar + 2 > d.len() {
            return Err(ErrorTx::NoSoportado);
        }
    }
    match envio.segmentar {
        Some(mss) => {
            if capacidades.segmentacion == 0
                || envio.suma.is_none()
                || mss == 0
                || cabeceras.protocolo != 6
                || cabeceras.datos >= d.len()
                || usize::from(mss) > usize::from(mtu)
            {
                return Err(ErrorTx::NoSoportado);
            }
            if d.len() > capacidades.segmentacion as usize {
                return Err(ErrorTx::Medida);
            }
        }
        None => {
            let maximo = usize::from(mtu) + ETH + if cabeceras.etiquetada { ETIQUETA } else { 0 };
            if d.len() > maximo {
                return Err(ErrorTx::Medida);
            }
        }
    }
    Ok(cabeceras)
}

fn sumar(mut s: u32, bytes: &[u8]) -> u32 {
    for par in bytes.chunks(2) {
        let alto = u32::from(par[0]) << 8;
        let bajo = par.get(1).map_or(0, |&b| u32::from(b));
        s = s.wrapping_add(alto | bajo);
    }
    s
}

fn plegar(mut s: u32) -> u16 {
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    s as u16
}

/// Para segmentar: deja en la suma de TCP la de la seudocabecera **sin** el
/// largo, que es como la esperan los chips que la completan por segmento.
/// `copia` es la trama (o al menos sus cabeceras) ya copiada.
pub fn seudocabecera_sin_largo(copia: &mut [u8], c: &Cabeceras) {
    let lugar = c.l4 + 16;
    let direcciones = match c.red {
        Red::Ipv4 => c.l3 + 12..c.l3 + 20,
        Red::Ipv6 => c.l3 + 8..c.l3 + 40,
        Red::Otra => return,
    };
    if c.protocolo != 6 || copia.len() < lugar + 2 || copia.len() < direcciones.end {
        return;
    }
    let suma = plegar(sumar(u32::from(c.protocolo), &copia[direcciones]));
    copia[lugar..lugar + 2].copy_from_slice(&suma.to_be_bytes());
}

/// `true` si sirve como dirección de un equipo.
pub fn mac_valida(mac: &[u8; 6]) -> bool {
    mac[0] & 1 == 0 && *mac != [0; 6]
}

/// Una dirección local al azar, para un aparato que no trae una válida.
pub fn mac_al_azar() -> [u8; 6] {
    let mut mac = [0u8; 6];
    if biblioteca::llamada::azar_obtener(&mut mac).is_err() {
        let t = biblioteca::tiempo::monotonico() as u64;
        mac.copy_from_slice(&t.to_le_bytes()[..6]);
    }
    mac[0] = mac[0] & 0xfc | 0x02;
    mac
}

pub fn texto_mac(m: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// La clave de Toeplitz de la verificación publicada de RSS: con ella el
/// reparto se puede comprobar contra valores conocidos.
pub const CLAVE_RSS: [u8; 40] = [
    0x6d, 0x5a, 0x56, 0xda, 0x25, 0x5b, 0x0e, 0xc2, 0x41, 0x67, 0x25, 0x3d, 0x43, 0xa3, 0x8f, 0xb0, 0xd0, 0xca, 0x2b,
    0xcb, 0xae, 0x7b, 0x30, 0xb4, 0x77, 0xcb, 0x2d, 0xa3, 0x80, 0x30, 0xf2, 0x0c, 0x6a, 0x42, 0xb7, 0x3b, 0xbe, 0xac,
    0x01, 0xfa,
];

/// La tabla de indirección de RSS: las colas en ronda.
pub fn indireccion(entradas: usize, colas: u16) -> Vec<u16> {
    let colas = usize::from(colas.max(1));
    (0..entradas).map(|i| (i % colas) as u16).collect()
}

/// Cuánto puede estar una cola con envíos pendientes sin terminar ninguno.
const PLAZO_COLGADA_NS: i64 = 5_000_000_000;

/// Vigila una cola: con trabajo pendiente tiene que avanzar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vigia {
    visto: u64,
    desde: i64,
}

impl Vigia {
    /// `hechos`: un contador que sube con cada terminación. `true` si hay
    /// pendientes y no terminó ninguno en 5 s.
    pub fn colgada(&mut self, hechos: u64, pendientes: bool, ahora: i64) -> bool {
        if !pendientes || hechos != self.visto || self.desde == 0 {
            self.visto = hechos;
            self.desde = ahora.max(1);
            return false;
        }
        ahora.saturating_sub(self.desde) > PLAZO_COLGADA_NS
    }
}

/// Cuántos reinicios seguidos se admiten antes de dar el aparato por perdido.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reinicios {
    cuantos: u32,
    primero: i64,
    pub total: u64,
}

impl Reinicios {
    /// `false` si ya van 4 en un minuto.
    pub fn permitir(&mut self, ahora: i64) -> bool {
        if ahora.saturating_sub(self.primero) > 60_000_000_000 {
            self.cuantos = 0;
        }
        if self.cuantos == 0 {
            self.primero = ahora;
        }
        self.cuantos = self.cuantos.saturating_add(1);
        self.total = self.total.saturating_add(1);
        self.cuantos <= 4
    }
}
