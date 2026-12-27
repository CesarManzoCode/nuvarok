//! Los bloques de NCM (USB CDC NCM 1.0, 16 y 32 bits) tal como los usa MBIM:
//! cada tabla de datagramas dice de qué sesión son («IPS» y el número).

use alloc::vec::Vec;

use crate::bytes::{fijar16, fijar32, poner16, poner32, trozo, u16_le, u32_le};

const NTH16: u32 = 0x484d_434e;
const NTH32: u32 = 0x686d_636e;
/// «IPS» y «ips», sin el byte de la sesión.
const IPS16: u32 = 0x0053_5049;
const IPS32: u32 = 0x0073_7069;
const SIGNATURA: u32 = 0x00ff_ffff;

/// Lo que `GET_NTB_PARAMETERS` dice del aparato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parametros {
    pub formatos: u16,
    pub max_entrada: u32,
    pub max_salida: u32,
    pub divisor_salida: u16,
    pub resto_salida: u16,
    pub alineacion_salida: u16,
    pub max_datagramas_salida: u16,
}

impl Default for Parametros {
    fn default() -> Parametros {
        Parametros { formatos: 1, max_entrada: 16384, max_salida: 16384, divisor_salida: 4, resto_salida: 0, alineacion_salida: 4, max_datagramas_salida: 0 }
    }
}

impl Parametros {
    /// De los 28 bytes de la respuesta.
    pub fn leer(d: &[u8]) -> Option<Parametros> {
        Some(Parametros {
            formatos: u16_le(d, 2)?,
            max_entrada: u32_le(d, 4)?,
            max_salida: u32_le(d, 16)?,
            divisor_salida: u16_le(d, 20)?,
            resto_salida: u16_le(d, 22)?,
            alineacion_salida: u16_le(d, 24)?,
            max_datagramas_salida: u16_le(d, 26)?,
        })
    }
}

fn redondear(n: usize, a: usize) -> usize {
    n.div_ceil(a.max(1)) * a.max(1)
}

/// El siguiente sitio donde cae un datagrama: `resto` módulo `divisor`.
fn colocar(en: usize, divisor: usize, resto: usize) -> usize {
    let d = divisor.max(1);
    let r = resto % d;
    en + (r + d - en % d) % d
}

/// Junta en un bloque todos los paquetes que quepan. Devuelve el bloque y
/// cuántos entraron (0 si el primero no cabe).
pub fn armar(p: &Parametros, corto: bool, sesion: u8, secuencia: u16, paquetes: &[&[u8]]) -> (Vec<u8>, usize) {
    let max = (p.max_salida as usize).clamp(2048, if corto { 65535 } else { 1 << 22 });
    let (cabecera, entrada, tabla_fija) = if corto { (12, 4, 8) } else { (16, 8, 16) };
    let alineacion = usize::from(p.alineacion_salida).clamp(4, 512);
    let divisor = usize::from(p.divisor_salida).clamp(1, 512);
    let resto = usize::from(p.resto_salida);
    let tope = match p.max_datagramas_salida {
        0 => 64,
        n => usize::from(n).min(64),
    };
    let mut r = alloc::vec![0u8; cabecera];
    let mut puestos: Vec<(usize, usize)> = Vec::new();
    for paquete in paquetes.iter().take(tope) {
        let en = colocar(r.len(), divisor, resto);
        let fin = en + paquete.len();
        // Detrás va la tabla con este y el cero del final.
        let con_tabla = redondear(fin, alineacion) + tabla_fija + (puestos.len() + 2) * entrada;
        if con_tabla > max || paquete.len() > 65535 {
            break;
        }
        r.resize(en, 0);
        r.extend_from_slice(paquete);
        puestos.push((en, paquete.len()));
    }
    if puestos.is_empty() {
        return (Vec::new(), 0);
    }
    r.resize(redondear(r.len(), alineacion), 0);
    let tabla = r.len();
    let largo_tabla = tabla_fija + (puestos.len() + 1) * entrada;
    if corto {
        poner32(&mut r, IPS16 | u32::from(sesion) << 24);
        poner16(&mut r, largo_tabla as u16);
        poner16(&mut r, 0);
        for &(en, l) in &puestos {
            poner16(&mut r, en as u16);
            poner16(&mut r, l as u16);
        }
        poner32(&mut r, 0);
    } else {
        poner32(&mut r, IPS32 | u32::from(sesion) << 24);
        poner16(&mut r, largo_tabla as u16);
        poner16(&mut r, 0);
        poner32(&mut r, 0);
        poner32(&mut r, 0);
        for &(en, l) in &puestos {
            poner32(&mut r, en as u32);
            poner32(&mut r, l as u32);
        }
        poner32(&mut r, 0);
        poner32(&mut r, 0);
    }
    let total = r.len();
    fijar16(&mut r, 4, cabecera as u16);
    fijar16(&mut r, 6, secuencia);
    if corto {
        fijar32(&mut r, 0, NTH16);
        fijar16(&mut r, 8, total as u16);
        fijar16(&mut r, 10, tabla as u16);
    } else {
        fijar32(&mut r, 0, NTH32);
        fijar32(&mut r, 8, total as u32);
        fijar32(&mut r, 12, tabla as u32);
    }
    (r, puestos.len())
}

/// Los paquetes de un bloque recibido, con su sesión. Lo que no cuadre se
/// ignora.
pub fn leer(d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut r = Vec::new();
    let (corto, mut tabla) = match u32_le(d, 0) {
        Some(NTH16) => (true, u16_le(d, 10).map(usize::from)),
        Some(NTH32) => (false, u32_le(d, 12).map(|n| n as usize)),
        _ => return r,
    };
    // Las tablas se encadenan; el tope corta los ciclos.
    for _ in 0..32 {
        let Some(t) = tabla.filter(|t| *t != 0 && *t < d.len()) else { break };
        let (Some(firma), Some(largo)) = (u32_le(d, t), u16_le(d, t + 4)) else { break };
        let (primera, entrada) = if corto { (8, 4) } else { (16, 8) };
        tabla = if corto { u16_le(d, t + 6).map(usize::from) } else { u32_le(d, t + 8).map(|n| n as usize) };
        if firma & SIGNATURA != if corto { IPS16 } else { IPS32 } {
            continue;
        }
        let sesion = (firma >> 24) as u8;
        let mut en = primera;
        while en + entrada <= usize::from(largo) && r.len() < 512 {
            let (i, l) = if corto {
                (u16_le(d, t + en).map(usize::from), u16_le(d, t + en + 2).map(usize::from))
            } else {
                (u32_le(d, t + en).map(|n| n as usize), u32_le(d, t + en + 4).map(|n| n as usize))
            };
            let (Some(i), Some(l)) = (i, l) else { break };
            if i == 0 || l == 0 {
                break;
            }
            if let Some(p) = trozo(d, i, l) {
                r.push((sesion, p));
            }
            en += entrada;
        }
    }
    r
}
