//! La extensión DisplayID, versiones 1.x y 2.0: sus tiempos (detallados, por
//! código, por mapa y por fórmula) y los bloques CTA que lleve dentro.

use super::{cta, suma, Edid, BLOQUE};
use crate::interfaz::Modo;
use crate::tiempos;
use alloc::format;

/// Largo de la cabecera de una sección.
const CABECERA: usize = 4;

pub(super) fn leer(e: &mut Edid, b: &[u8]) {
    // El byte 0 es la etiqueta de la extensión; después va la sección.
    let Some(seccion) = b.get(1..b.len().min(BLOQUE - 1)) else { return };
    if seccion.len() < CABECERA {
        e.anotar(format!("DisplayID: sección de {} bytes", seccion.len()));
        return;
    }
    let version = seccion[0] >> 4;
    if version != 1 && version != 2 {
        e.anotar(format!("DisplayID: versión {:#04x} desconocida", seccion[0]));
    }
    let largo = usize::from(seccion[1]);
    match seccion.get(..CABECERA + largo + 1) {
        Some(entera) if suma(entera) != 0 => e.anotar(format!("DisplayID: la suma de la sección da {:#04x}", suma(entera))),
        Some(_) => {}
        None => e.anotar(format!("DisplayID: la sección declara {} bytes y no caben", largo)),
    }
    let mut resto = &seccion[CABECERA..seccion.len().min(CABECERA + largo)];
    while resto.len() >= 3 {
        let (etiqueta, revision, n) = (resto[0], resto[1], usize::from(resto[2]));
        // Ceros: relleno hasta el final.
        if etiqueta == 0 && n == 0 {
            break;
        }
        let Some(datos) = resto.get(3..3 + n) else {
            e.anotar(format!("DisplayID: el bloque {:#04x} declara {} bytes y quedan {}", etiqueta, n, resto.len() - 3));
            break;
        };
        bloque(e, etiqueta, revision, datos);
        resto = &resto[3 + n..];
    }
}

fn bloque(e: &mut Edid, etiqueta: u8, revision: u8, datos: &[u8]) {
    match etiqueta {
        // Tipo I (1.x, reloj en 10 kHz) y tipo VII (2.0, en 1 kHz).
        0x03 => datos.chunks_exact(20).for_each(|t| tiempo_detallado(e, t, 10)),
        0x22 => datos.chunks_exact(20).for_each(|t| tiempo_detallado(e, t, 1)),
        0x04 => datos.chunks_exact(11).for_each(|t| tipo_2(e, t)),
        0x05 => datos.chunks_exact(3).for_each(|t| tipo_3(e, t)),
        // Códigos: tipo IV (1.x) y tipo VIII (2.0, que puede usar dos bytes).
        0x06 | 0x23 => {
            let ancho = if etiqueta == 0x23 && revision & 0x08 != 0 { 2 } else { 1 };
            for c in datos.chunks_exact(ancho) {
                codigo(e, revision >> 6, c[0]);
            }
        }
        0x07 => mapa(e, datos, 0),
        0x08 => mapa(e, datos, 1),
        // Fórmula: tipo IX (6 bytes) y tipo X (6 más los que diga la revisión).
        0x24 => datos.chunks_exact(6).for_each(|t| formula(e, t)),
        0x2a => datos.chunks_exact(6 + usize::from((revision >> 4) & 7)).for_each(|t| formula(e, t)),
        0x81 => cta::bloques_de_datos(e, datos),
        _ => {}
    }
}

fn entero(b: &[u8], i: usize) -> u32 {
    u32::from(u16::from_le_bytes([b[i], b[i + 1]]))
}

/// Un tiempo detallado de 20 bytes; `unidad_khz` es la del reloj.
pub(super) fn tiempo_detallado(e: &mut Edid, t: &[u8], unidad_khz: u32) {
    if t.len() < 20 {
        return;
    }
    let reloj = (u32::from_le_bytes([t[0], t[1], t[2], 0]) + 1) * unidad_khz;
    let ancho = entero(t, 4) + 1;
    let h_blanqueo = entero(t, 6) + 1;
    let h_frente = (entero(t, 8) & 0x7fff) + 1;
    let h_sinc = entero(t, 10) + 1;
    let alto = entero(t, 12) + 1;
    let v_blanqueo = entero(t, 14) + 1;
    let v_frente = (entero(t, 16) & 0x7fff) + 1;
    let v_sinc = entero(t, 18) + 1;
    let entrelazado = t[3] & 0x10 != 0;
    // En entrelazado el alto es del cuadro y el blanqueo, de cada campo.
    let veces = if entrelazado { 2 } else { 1 };
    let modo = Modo {
        ancho,
        alto,
        reloj_khz: reloj,
        h_total: ancho + h_blanqueo,
        h_sinc_inicio: ancho + h_frente,
        h_sinc_fin: ancho + h_frente + h_sinc,
        v_total: alto + v_blanqueo * veces + u32::from(entrelazado),
        v_sinc_inicio: alto + v_frente * veces,
        v_sinc_fin: alto + (v_frente + v_sinc) * veces,
        h_positivo: entero(t, 8) & 0x8000 != 0,
        v_positivo: entero(t, 16) & 0x8000 != 0,
        entrelazado,
        vic: 0,
        preferido: t[3] & 0x80 != 0,
    };
    e.agregar(modo, "tiempo detallado de DisplayID");
}

/// El tipo II: 11 bytes, con lo horizontal en celdas de 8.
fn tipo_2(e: &mut Edid, t: &[u8]) {
    let reloj = (u32::from_le_bytes([t[0], t[1], t[2], 0]) + 1) * 10;
    let ancho = ((u32::from(t[4]) | u32::from(t[5] & 1) << 8) + 1) * 8;
    let h_blanqueo = (u32::from(t[5] >> 1) + 1) * 8;
    let h_frente = (u32::from(t[6] >> 4) + 1) * 8;
    let h_sinc = (u32::from(t[6] & 15) + 1) * 8;
    let alto = (u32::from(t[7]) | u32::from(t[8] & 15) << 8) + 1;
    let v_blanqueo = u32::from(t[9]) + 1;
    let v_frente = u32::from(t[10] >> 4) + 1;
    let v_sinc = u32::from(t[10] & 15) + 1;
    let entrelazado = t[3] & 0x10 != 0;
    let veces = if entrelazado { 2 } else { 1 };
    let modo = Modo {
        ancho,
        alto,
        reloj_khz: reloj,
        h_total: ancho + h_blanqueo,
        h_sinc_inicio: ancho + h_frente,
        h_sinc_fin: ancho + h_frente + h_sinc,
        v_total: alto + v_blanqueo * veces + u32::from(entrelazado),
        v_sinc_inicio: alto + v_frente * veces,
        v_sinc_fin: alto + (v_frente + v_sinc) * veces,
        h_positivo: t[3] & 0x08 != 0,
        v_positivo: t[3] & 0x04 != 0,
        entrelazado,
        vic: 0,
        preferido: t[3] & 0x80 != 0,
    };
    e.agregar(modo, "tiempo de tipo II");
}

/// El tipo III: ancho, forma y refresco, para calcular con CVT.
fn tipo_3(e: &mut Edid, t: &[u8]) {
    let ancho = (u32::from(t[1]) + 1) * 8;
    let (num, den) = match t[0] & 15 {
        0 => (1, 1),
        1 => (5, 4),
        2 => (4, 3),
        3 => (15, 9),
        4 => (16, 9),
        5 => (16, 10),
        6 => (64, 27),
        7 => (256, 135),
        otra => {
            e.anotar(format!("DisplayID: forma {} sin definir", otra));
            return;
        }
    };
    let formula = (t[0] >> 4) & 7;
    if t[2] & 0x80 != 0 || formula > 1 {
        e.anotar(format!("DisplayID: tiempo de tipo III entrelazado o de fórmula desconocida ({:02x?})", t));
        return;
    }
    let mhz = (u32::from(t[2] & 0x7f) + 1) * 1000;
    let mut modo = tiempos::cvt(ancho, ancho * den / num, mhz, formula == 1);
    modo.preferido = t[0] & 0x80 != 0;
    e.agregar(modo, "tiempo de tipo III");
}

/// Un código: 0 identificador DMT, 1 VIC de CTA, 2 VIC de HDMI.
fn codigo(e: &mut Edid, clase: u8, c: u8) {
    let modo = match clase {
        0 => tiempos::dmt_por_id(c),
        1 => tiempos::cea(c),
        2 => [95, 94, 93, 98].get(usize::from(c).wrapping_sub(1)).and_then(|&v| tiempos::cea(v)),
        _ => None,
    };
    match modo {
        Some(m) => e.agregar(m, "código de DisplayID"),
        None => e.anotar(format!("DisplayID: código {} de clase {} desconocido", c, clase)),
    }
}

/// Un mapa de bits: el bit n es el identificador (o VIC) n + 1.
fn mapa(e: &mut Edid, datos: &[u8], clase: u8) {
    for (i, &b) in datos.iter().take(31).enumerate() {
        for bit in 0..8 {
            if b & (1 << bit) != 0 {
                codigo(e, clase, (i * 8 + bit + 1) as u8);
            }
        }
    }
}

fn formula(e: &mut Edid, t: &[u8]) {
    let ancho = entero(t, 1) + 1;
    let alto = entero(t, 3) + 1;
    let alto_del_refresco = t.get(6).map_or(0, |&b| u32::from(b & 3) << 8);
    let mhz = (u32::from(t[5]) + alto_del_refresco + 1) * 1000;
    let modo = match t[0] & 7 {
        0 => tiempos::cvt(ancho, alto, mhz, false),
        1 => tiempos::cvt(ancho, alto, mhz, true),
        2 => tiempos::cvt_reducido_2(ancho, alto, mhz),
        otra => {
            e.anotar(format!("DisplayID: fórmula {} que no se calcula ({}x{})", otra, ancho, alto));
            return;
        }
    };
    e.agregar(modo, "tiempo por fórmula");
}
