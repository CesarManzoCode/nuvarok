//! WMM: el elemento del fabricante `00:50:f2`, tipo 2, y los parámetros EDCA.

use alloc::vec::Vec;

use controlador::familias::wifi::{Acceso, Edca};

use crate::elementos::{Elementos, id, poner_elemento};
use crate::u16le;

const OUI: [u8; 4] = [0x00, 0x50, 0xf2, 2];

/// El orden en que van las categorías en el aire.
const EN_EL_AIRE: [Acceso; 4] = [Acceso::Normal, Acceso::Fondo, Acceso::Video, Acceso::Voz];

/// Lo que dice el punto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parametros {
    pub edca: [Edca; 4],
    /// Cambia cuando cambian los parámetros.
    pub cuenta: u8,
    /// Admite U-APSD.
    pub uapsd: bool,
}

/// El elemento de parámetros (subtipo 1) o el de información (0).
pub fn leer(elementos: &[u8]) -> Option<Parametros> {
    let c = Elementos(elementos)
        .filter(|e| e.0 == id::FABRICANTE)
        .find_map(|e| e.1.strip_prefix(&OUI).filter(|c| matches!(c, [0 | 1, 1, _, ..])))?;
    let info = c[2];
    let mut p = Parametros { edca: Edca::POR_OMISION, cuenta: info & 0x0f, uapsd: info & 0x80 != 0 };
    if c[0] == 1 {
        for r in c.get(4..20)?.chunks_exact(4) {
            let quien = EN_EL_AIRE[usize::from(r[0] >> 5 & 3)];
            let ventana = |n: u8| (1u32 << n).wrapping_sub(1) as u16;
            let (min, max) = (r[1] & 0xf, r[1] >> 4);
            // Un AIFSN menor que 2 o ventanas al revés son de un punto con errores.
            if r[0] & 0xf < 2 || min > max {
                return Some(Parametros { edca: Edca::POR_OMISION, ..p });
            }
            p.edca[quien as usize] = Edca {
                aifsn: r[0] & 0xf,
                cw_min: ventana(min),
                cw_max: ventana(max),
                txop: u16le(r, 2)?,
                admision: r[0] & 0x10 != 0,
                uapsd: false,
            };
        }
    }
    Some(p)
}

/// El de información de una estación: categorías con U-APSD y tramas por periodo.
pub fn informacion(uapsd: u8, por_servicio: u8) -> Vec<u8> {
    let largo = match por_servicio {
        2 => 1,
        4 => 2,
        6 => 3,
        _ => 0,
    };
    let mut r = Vec::new();
    let [a, b, c, d] = OUI;
    poner_elemento(&mut r, id::FABRICANTE, &[a, b, c, d, 0, 1, uapsd & 0xf | largo << 5]);
    r
}

/// Lo que pide una estación en el suyo.
pub fn leer_informacion(elementos: &[u8]) -> Option<(u8, u8)> {
    let c = Elementos(elementos)
        .filter(|e| e.0 == id::FABRICANTE)
        .find_map(|e| e.1.strip_prefix(&OUI).filter(|c| matches!(c, [0, 1, _, ..])))?;
    Some((c[2] & 0xf, (c[2] >> 5 & 3) * 2))
}

/// Los que anuncia un punto de acceso propio.
pub fn de_punto(cuenta: u8, uapsd: bool) -> Vec<u8> {
    let mut c = Vec::from(OUI);
    c.extend_from_slice(&[1, 1, cuenta & 0x0f | u8::from(uapsd) << 7, 0]);
    for (n, a) in EN_EL_AIRE.iter().enumerate() {
        let e = Edca::POR_OMISION[*a as usize];
        c.push(e.aifsn | (n as u8) << 5);
        c.push(exponente(e.cw_min) | exponente(e.cw_max) << 4);
        c.extend_from_slice(&e.txop.to_le_bytes());
    }
    let mut r = Vec::new();
    poner_elemento(&mut r, id::FABRICANTE, &c);
    r
}

fn exponente(ventana: u16) -> u8 {
    (16 - ventana.leading_zeros()) as u8
}

/// La categoría con que se puede mandar: si el punto exige admisión para la que
/// toca, se baja a la siguiente que no.
pub fn permitida(edca: &[Edca; 4], a: Acceso) -> Acceso {
    let mut n = a as usize;
    while edca[n].admision && n > 0 {
        n -= 1;
    }
    Acceso::TODOS[n]
}
