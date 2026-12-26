//! QMAP: varios paquetes IP por transferencia, cada uno con la sesión (el
//! «mux id») a la que pertenece. Cabecera: banderas, sesión y largo (de mayor a
//! menor) que cuenta el relleno; en la versión 5 los datos que llegan traen
//! además 4 bytes de la suma de control.

use alloc::vec::Vec;

use crate::bytes::{trozo, u16_be};

const ORDEN: u8 = 0x80;
const OTRA_CABECERA: u8 = 0x40;
const RELLENO: u8 = 0x3f;

/// Agrega a `bloque` un paquete de la sesión `mux`, rellenado a 4 bytes. Falso
/// si no cabe en `max`.
pub fn agregar(bloque: &mut Vec<u8>, mux: u8, paquete: &[u8], max: usize) -> bool {
    let relleno = paquete.len().wrapping_neg() % 4;
    let largo = paquete.len() + relleno;
    let Ok(dicho) = u16::try_from(largo) else { return false };
    if paquete.is_empty() || bloque.len() + 4 + largo > max {
        return false;
    }
    bloque.push(relleno as u8);
    bloque.push(mux);
    bloque.extend_from_slice(&dicho.to_be_bytes());
    bloque.extend_from_slice(paquete);
    bloque.resize(bloque.len() + relleno, 0);
    true
}

/// Los paquetes de datos de una transferencia recibida, con su sesión. Las
/// órdenes de control del módem se saltan.
pub fn separar(d: &[u8], v5: bool) -> Vec<(u8, &[u8])> {
    let mut r = Vec::new();
    let mut en = 0usize;
    while r.len() < 512 {
        let (Some(&banderas), Some(&mux), Some(largo)) = (d.get(en), d.get(en + 1), u16_be(d, en + 2)) else { break };
        let largo = usize::from(largo);
        if largo == 0 {
            break;
        }
        en += 4;
        if banderas & ORDEN == 0 && v5 {
            if banderas & OTRA_CABECERA == 0 {
                break;
            }
            en += 4;
        }
        let Some(p) = trozo(d, en, largo) else { break };
        en += largo;
        let relleno = usize::from(banderas & RELLENO);
        if banderas & ORDEN == 0
            && let Some(p) = largo.checked_sub(relleno).and_then(|n| p.get(..n))
        {
            r.push((mux, p));
        }
    }
    r
}
