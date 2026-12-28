//! El puntero absoluto de VMware (vmmouse): una cola de palabras que se lee por
//! la puerta trasera. Lo que se le manda y lo que contesta, en I-084.

use alloc::vec::Vec;

use controlador::Fallo;

use crate::puerta::{self, MAGIA, Registros};

const LEER_IDENTIDAD: u32 = 0x4541_4552;
const DESACTIVAR: u32 = 0xf5;
const PEDIR_ABSOLUTO: u32 = 0x5342_4152;
const VERSION: u32 = 0x3442_554a;
const PAQUETE_RELATIVO: u32 = 0x0001_0000;
const IZQUIERDO: u32 = 0x20;
const DERECHO: u32 = 0x10;
const MEDIO: u32 = 0x08;
/// Palabras de un paquete: botones, x, y y rueda.
const PAQUETE: u32 = 4;

fn con(orden: u32, b: u32) -> Result<Registros, Fallo> {
    puerta::llamar(Registros { a: MAGIA, b, c: orden, d: 0, si: 0, di: 0 })
}

/// Cuántas palabras esperan; `None` si el aparato se descompuso.
fn esperando() -> Result<Option<u32>, Fallo> {
    let estado = con(puerta::PUNTERO_ESTADO, 0)?.a;
    Ok((estado >> 16 != 0xffff).then_some(estado & 0xffff))
}

pub fn activar() -> Result<(), Fallo> {
    con(puerta::PUNTERO_ORDEN, LEER_IDENTIDAD)?;
    if esperando()?.is_none_or(|n| n == 0) || con(puerta::PUNTERO_DATOS, 1)?.a != VERSION {
        return Err(Fallo::no_soportado("este VMware no tiene puntero absoluto"));
    }
    con(puerta::PUNTERO_ORDEN, PEDIR_ABSOLUTO)?;
    Ok(())
}

pub fn desactivar() -> Result<(), Fallo> {
    con(puerta::PUNTERO_ORDEN, DESACTIVAR).map(drop)
}

/// Los paquetes que haya, como sucesos de puntero. Si el aparato se
/// descompuso, se vuelve a activar.
pub fn leer(sucesos: &mut Vec<Vec<u8>>) -> Result<(), Fallo> {
    // Con tope: el anfitrión no puede tenernos aquí para siempre.
    for _ in 0..256 {
        let Some(n) = esperando()? else { return activar() };
        if n < PAQUETE {
            break;
        }
        let p = con(puerta::PUNTERO_DATOS, PAQUETE)?;
        if p.a & PAQUETE_RELATIVO != 0 {
            continue;
        }
        let mut botones = 0u8;
        for (bit, b) in [(IZQUIERDO, 1), (DERECHO, 2), (MEDIO, 4)] {
            if p.a & bit != 0 {
                botones |= b;
            }
        }
        // La rueda llega con el signo al revés: hacia arriba, -1.
        let rueda = (p.d as i32).saturating_neg().clamp(-127, 127) as i8;
        // x, y, botones, rueda, rueda horizontal y si los botones valen.
        let mut s = Vec::with_capacity(8);
        s.extend_from_slice(&(p.b.min(0xffff) as u16).to_le_bytes());
        s.extend_from_slice(&(p.c.min(0xffff) as u16).to_le_bytes());
        s.extend_from_slice(&[botones, rueda as u8, 0, 1]);
        sucesos.push(s);
    }
    Ok(())
}
