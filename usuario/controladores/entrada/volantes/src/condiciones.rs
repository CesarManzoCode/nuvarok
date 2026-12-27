//! Cómo pide cada familia de volantes una condición (resorte, amortiguador,
//! inercia o fricción) que calcula ella misma. Formatos en la hoja I-121.

use alloc::vec::Vec;

use controlador::familias::entrada::Condicion;

/// El orden en que se guardan: resorte, amortiguador, inercia y fricción.
pub const RESORTE: usize = 0;
pub const AMORTIGUADOR: usize = 1;
pub const INERCIA: usize = 2;
pub const FRICCION: usize = 3;

/// La condición con la ganancia puesta. Los topes van de 0 a 32767.
pub fn con_ganancia(c: Condicion, ganancia: u16) -> Condicion {
    let g = i32::from(ganancia);
    let coef = |v: i16| (i64::from(v) * i64::from(g) / 65535) as i16;
    let tope = |v: u16| (u32::from(v.min(32767)) * u32::from(ganancia) / 65535) as u16;
    Condicion {
        coef_positivo: coef(c.coef_positivo),
        coef_negativo: coef(c.coef_negativo),
        tope_positivo: tope(c.tope_positivo),
        tope_negativo: tope(c.tope_negativo),
        ..c
    }
}

/// Fanatec, ranura `n` (0 a 3) de la base, sin el byte que la enciende.
pub fn fanatec(n: usize, c: &Condicion, ocho_bits: bool) -> Vec<u8> {
    let bits = if ocho_bits { 8 } else { 4 };
    // Coeficiente de 0 a 2^bits-1, redondeado.
    let coef = |v: i16, bits: u32| ((u32::from(v.unsigned_abs().min(32767)) * ((1 << bits) - 1) + 16383) / 32767) as u8;
    let tope = ((u32::from(c.tope_positivo) * 2).min(0xffff) >> 8) as u8;
    if n == RESORTE {
        // Los dos bordes de la zona muerta, en 11 bits (se mandan 8).
        let borde = |v: i32| ((v + 0x8000).clamp(0, 0xffff) >> 8) as u8;
        let medio = i32::from(c.zona_muerta) / 2;
        let signos = u8::from(c.coef_positivo < 0) << 4 | u8::from(c.coef_negativo < 0);
        let coefs = coef(c.coef_positivo, 4) << 4 | coef(c.coef_negativo, 4);
        let (d1, d2) = (borde(i32::from(c.centro) - medio), borde(i32::from(c.centro) + medio));
        return alloc::vec![0x0b, d1, d2, coefs, signos, tope];
    }
    let (cn, cp) = (coef(c.coef_negativo, bits), coef(c.coef_positivo, bits));
    alloc::vec![0x0c, cn, u8::from(c.coef_negativo < 0), cp, u8::from(c.coef_positivo < 0), tope]
}

/// Logitech clásico: el tipo de fuerza y sus parámetros, para una ranura.
pub fn logitech(n: usize, c: &Condicion) -> Vec<u8> {
    // Coeficiente doblado y recortado a `bits` de arriba.
    let escala = |v: u32, bits: u32| ((v * 2).min(0xffff) >> (16 - bits)) as u8;
    let (k1, k2) = (u32::from(c.coef_negativo.unsigned_abs()), u32::from(c.coef_positivo.unsigned_abs()));
    let (s1, s2) = (u8::from(c.coef_negativo < 0), u8::from(c.coef_positivo < 0));
    let tope = ((u32::from(c.tope_positivo) * 2).min(0xffff) >> 8) as u8;
    match n {
        RESORTE => {
            let borde = |v: i32| (((v + 0x8000) & 0xffff) >> 5) as u16;
            let medio = i32::from(c.zona_muerta) / 2;
            let mut d1 = borde(i32::from(c.centro) - medio);
            let mut d2 = borde(i32::from(c.centro) + medio);
            let (mut k1, mut k2) = (k1, k2);
            if k1 < 2048 {
                d1 = 0;
            } else {
                k1 -= 2048;
            }
            if k2 < 2048 {
                d2 = 2047;
            } else {
                k2 -= 2048;
            }
            let coefs = escala(k2, 4) << 4 | escala(k1, 4);
            let bajos = ((d2 & 7) as u8) << 5 | ((d1 & 7) as u8) << 1 | s2 << 4 | s1;
            alloc::vec![0x0b, (d1 >> 3) as u8, (d2 >> 3) as u8, coefs, bajos, tope]
        }
        AMORTIGUADOR => alloc::vec![0x0c, escala(k1, 4), s1, escala(k2, 4), s2, tope],
        _ => alloc::vec![0x0e, escala(k1, 8), escala(k2, 8), tope, s2 << 4 | s1, 0],
    }
}

/// Lo que sigue al número de efecto y al código 0x64 en un T300RS y afines.
pub fn t300(n: usize, c: &Condicion) -> Vec<u8> {
    const FIJOS: [u8; 8] = [0xfe, 0xff, 0xfe, 0xff, 0xfe, 0xff, 0xfe, 0xff];
    let maximo: u16 = if n == RESORTE { 0x6aa6 } else { 0x7ffc };
    let medio = i32::from(c.zona_muerta) / 2;
    let borde = |v: i32| v.clamp(-0x7fff, 0x7fff) as i16;
    let tope = |v: u16| (u32::from(v) * u32::from(maximo) / 32767).min(u32::from(maximo)) as u16;
    let mut r = Vec::new();
    for v in [c.coef_positivo, c.coef_negativo, borde(i32::from(c.centro) + medio), borde(i32::from(c.centro) - medio)] {
        r.extend_from_slice(&v.to_le_bytes());
    }
    for v in [tope(c.tope_positivo), tope(c.tope_negativo)] {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r.extend_from_slice(&FIJOS);
    r.extend_from_slice(&maximo.to_le_bytes());
    r.extend_from_slice(&maximo.to_le_bytes());
    // El tipo y los tiempos: sin fin y sin retardo.
    r.push(if n == RESORTE { 0x06 } else { 0x07 });
    r.extend_from_slice(&[0x4f, 0xff, 0xff, 0, 0, 0, 0, 0, 0xff, 0xff]);
    r
}

/// T150 y TMX: los ocho bytes de la segunda parte de una condición.
pub fn t150(n: usize, c: &Condicion) -> [u8; 8] {
    let tope = |v: u16| {
        // El resorte llega a 0x54 y el amortiguador a 0x64.
        let paso: u32 = if n == RESORTE { 0x030c } else { 0x028f };
        (u32::from(v) * 2 / paso) as u8
    };
    let coef = |v: i16| (v / 0x147) as i8 as u8;
    let [c0, c1] = (c.centro / 65).to_le_bytes();
    let [z0, z1] = (c.zona_muerta / 65).to_le_bytes();
    [coef(c.coef_positivo), coef(c.coef_negativo), c0, c1, z0, z1, tope(c.tope_positivo), tope(c.tope_negativo)]
}

/// HID++ 0x8123: desde el byte 6 de la descarga.
pub fn hidpp(c: &Condicion) -> [u8; 12] {
    let mut r = [0; 12];
    let campos = [
        c.tope_negativo.to_be_bytes(),
        c.coef_negativo.to_be_bytes(),
        (c.zona_muerta >> 1).to_be_bytes(),
        c.centro.to_be_bytes(),
        c.coef_positivo.to_be_bytes(),
        c.tope_positivo.to_be_bytes(),
    ];
    for (d, o) in r.chunks_exact_mut(2).zip(campos) {
        d.copy_from_slice(&o);
    }
    r
}
