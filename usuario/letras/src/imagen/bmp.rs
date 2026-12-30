//! BMP: de 1 a 32 bits, con paleta, máscaras de color y RLE4/RLE8.

use alloc::string::String;
use alloc::vec::Vec;

use super::{Imagenes, lienzo, medidas};

fn u16_en(d: &[u8], i: usize) -> u32 {
    d.get(i..i + 2).map_or(0, |b| u32::from(u16::from_le_bytes([b[0], b[1]])))
}

fn u32_en(d: &[u8], i: usize) -> u32 {
    d.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// El canal que marca `mascara`, llevado a 8 bits.
fn canal(v: u32, mascara: u32) -> u32 {
    if mascara == 0 {
        return 0;
    }
    let c = (v & mascara) >> mascara.trailing_zeros();
    let max = mascara >> mascara.trailing_zeros();
    ((u64::from(c) * 255 + u64::from(max) / 2) / u64::from(max)) as u32
}

pub(super) fn abrir(d: &[u8]) -> Result<Imagenes, String> {
    let mal = || String::from("BMP que no se entiende");
    let desde = u32_en(d, 10) as usize;
    let cabecera = u32_en(d, 14) as usize;
    let (ancho, alto, bits, compresion, usados) = match cabecera {
        12 => (u16_en(d, 18) as i32, u16_en(d, 20) as i32, u16_en(d, 24), 0, 0),
        40..=256 => (u32_en(d, 18) as i32, u32_en(d, 22) as i32, u16_en(d, 28), u32_en(d, 30), u32_en(d, 46)),
        _ => return Err(mal()),
    };
    let de_arriba = alto < 0;
    let (ancho, alto) = (ancho.max(0) as u32, alto.unsigned_abs());
    let n = medidas(ancho, alto)?;
    let mut salida = lienzo(n)?;
    let (w, h) = (ancho as usize, alto as usize);
    let mascaras = if matches!(compresion, 3 | 6) {
        let a = if cabecera >= 56 || compresion == 6 { u32_en(d, 66) } else { 0 };
        [u32_en(d, 54), u32_en(d, 58), u32_en(d, 62), a]
    } else if bits == 16 {
        [0x7C00, 0x03E0, 0x001F, 0]
    } else {
        [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0]
    };
    let mut paleta: Vec<u32> = Vec::new();
    if bits <= 8 {
        let paso = if cabecera == 12 { 3 } else { 4 };
        let cuantos = if usados == 0 { 1usize << bits } else { (usados as usize).min(256) };
        for k in 0..cuantos {
            let e = 14 + cabecera + paso * k;
            let Some(c) = d.get(e..e + 3) else { break };
            paleta.push(0xFF00_0000 | u32::from(c[2]) << 16 | u32::from(c[1]) << 8 | u32::from(c[0]));
        }
    }
    let color = |i: u8| paleta.get(usize::from(i)).copied().unwrap_or(0xFF00_0000);
    let datos = d.get(desde..).ok_or_else(mal)?;
    // La fila `y` del archivo en la imagen.
    let fila = |y: usize| if de_arriba { y } else { h - 1 - y };
    match (compresion, bits) {
        (1, 8) | (2, 4) => {
            let cuatro = compresion == 2;
            let (mut x, mut y, mut p) = (0usize, 0usize, 0usize);
            let mut poner = |x: usize, y: usize, v: u8| {
                if x < w && y < h {
                    salida[fila(y) * w + x] = color(v);
                }
            };
            let de = |b: u8, k: usize| if !cuatro { b } else if k % 2 == 0 { b >> 4 } else { b & 15 };
            while let (Some(&a), Some(&b)) = (datos.get(p), datos.get(p + 1)) {
                p += 2;
                if a > 0 {
                    for k in 0..usize::from(a) {
                        poner(x, y, de(b, k));
                        x += 1;
                    }
                    continue;
                }
                match b {
                    0 => (x, y) = (0, y + 1),
                    1 => break,
                    2 => {
                        x += usize::from(datos.get(p).copied().unwrap_or(0));
                        y += usize::from(datos.get(p + 1).copied().unwrap_or(0));
                        p += 2;
                    }
                    n => {
                        let n = usize::from(n);
                        for k in 0..n {
                            let i = if cuatro { k / 2 } else { k };
                            poner(x, y, de(datos.get(p + i).copied().unwrap_or(0), k));
                            x += 1;
                        }
                        let bytes = if cuatro { n.div_ceil(2) } else { n };
                        p += bytes + bytes % 2;
                    }
                }
                if y >= h {
                    break;
                }
            }
        }
        (0 | 3 | 6, 1 | 4 | 8 | 16 | 24 | 32) => {
            let paso = (w * bits as usize).div_ceil(32) * 4;
            for y in 0..h {
                let Some(r) = datos.get(y * paso..y * paso + (w * bits as usize).div_ceil(8)) else { break };
                for x in 0..w {
                    salida[fila(y) * w + x] = match bits {
                        1 | 4 | 8 => {
                            let b = bits as usize;
                            let bit = x * b;
                            color(((u32::from(r[bit / 8]) >> (8 - b - bit % 8)) & ((1 << b) - 1)) as u8)
                        }
                        24 => 0xFF00_0000 | u32::from(r[3 * x + 2]) << 16 | u32::from(r[3 * x + 1]) << 8 | u32::from(r[3 * x]),
                        _ => {
                            let v = if bits == 16 { u16_en(r, 2 * x) } else { u32_en(r, 4 * x) };
                            let a = if mascaras[3] == 0 { 255 } else { canal(v, mascaras[3]) };
                            a << 24 | canal(v, mascaras[0]) << 16 | canal(v, mascaras[1]) << 8 | canal(v, mascaras[2])
                        }
                    };
                }
            }
        }
        _ => return Err(mal()),
    }
    Ok(Imagenes::quieta(ancho, alto, salida))
}
