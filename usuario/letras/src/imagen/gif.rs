//! GIF (87a y 89a), con su animación.

use alloc::string::String;
use alloc::vec::Vec;

use super::{Cuadro, Imagenes, agregar, lienzo, medidas};

fn u16_en(d: &[u8], i: usize) -> usize {
    d.get(i..i + 2).map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])))
}

/// Los subbloques desde `pos`, juntos; deja `pos` tras el terminador.
fn subbloques(d: &[u8], pos: &mut usize) -> Vec<u8> {
    let mut v = Vec::new();
    while let Some(&n) = d.get(*pos) {
        *pos += 1;
        if n == 0 {
            break;
        }
        let fin = (*pos + usize::from(n)).min(d.len());
        v.extend_from_slice(&d[(*pos).min(fin)..fin]);
        *pos = fin;
    }
    v
}

/// LZW de códigos de largo creciente; llena `salida` hasta donde alcance.
fn lzw(datos: &[u8], minimo: u8, salida: &mut [u8]) {
    if !(2..=11).contains(&minimo) {
        return;
    }
    let limpiar = 1usize << minimo;
    let fin = limpiar + 1;
    let mut prefijo = [0u16; 4096];
    let mut sufijo = [0u8; 4096];
    let mut pila = [0u8; 4097];
    let (mut largo, mut siguiente) = (u32::from(minimo) + 1, fin + 1);
    let mut antes: Option<usize> = None;
    let mut primero = 0u8;
    let (mut acumulado, mut bits, mut pos, mut hecho) = (0u32, 0u32, 0usize, 0usize);
    while hecho < salida.len() {
        while bits < largo {
            let Some(&b) = datos.get(pos) else { return };
            pos += 1;
            acumulado |= u32::from(b) << bits;
            bits += 8;
        }
        let codigo = (acumulado & ((1 << largo) - 1)) as usize;
        acumulado >>= largo;
        bits -= largo;
        if codigo == limpiar {
            largo = u32::from(minimo) + 1;
            siguiente = fin + 1;
            antes = None;
            continue;
        }
        if codigo == fin || codigo > siguiente || (codigo == siguiente && antes.is_none()) {
            return;
        }
        let mut n = 0;
        let mut c = codigo;
        if codigo == siguiente {
            pila[0] = primero;
            n = 1;
            c = antes.unwrap_or(0);
        }
        while c > fin && n < 4096 {
            pila[n] = sufijo[c];
            n += 1;
            c = usize::from(prefijo[c]);
        }
        primero = c as u8;
        pila[n] = primero;
        n += 1;
        for k in (0..n).rev() {
            if let Some(s) = salida.get_mut(hecho) {
                *s = pila[k];
                hecho += 1;
            }
        }
        if let Some(a) = antes
            && siguiente < 4096
        {
            prefijo[siguiente] = a as u16;
            sufijo[siguiente] = primero;
            siguiente += 1;
            if siguiente == 1 << largo && largo < 12 {
                largo += 1;
            }
        }
        antes = Some(codigo);
    }
}

pub(super) fn abrir(d: &[u8]) -> Result<Imagenes, String> {
    if d.len() < 13 {
        return Err(String::from("GIF cortado"));
    }
    let (ancho, alto) = (u16_en(d, 6) as u32, u16_en(d, 8) as u32);
    let mut fondo = lienzo(medidas(ancho, alto)?)?;
    let paleta = |pos: &mut usize, banderas: u8| -> Vec<u32> {
        if banderas & 0x80 == 0 {
            return Vec::new();
        }
        let n = 2usize << (banderas & 7);
        let v = d
            .get(*pos..*pos + 3 * n)
            .unwrap_or(&[])
            .chunks_exact(3)
            .map(|c| 0xFF00_0000 | u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]))
            .collect();
        *pos += 3 * n;
        v
    };
    let mut pos = 13;
    let global = paleta(&mut pos, d[10]);
    let mut cuadros: Vec<Cuadro> = Vec::new();
    // Lo del control gráfico del cuadro que viene.
    let (mut ms, mut quitar, mut transparente) = (100u32, 0u8, None);
    while let Some(&b) = d.get(pos) {
        pos += 1;
        match b {
            0x21 => {
                let etiqueta = d.get(pos).copied().unwrap_or(0);
                pos += 1;
                let c = subbloques(d, &mut pos);
                if etiqueta == 0xF9 && c.len() >= 4 {
                    quitar = c[0] >> 2 & 7;
                    let t = u32::from(u16::from_le_bytes([c[1], c[2]]));
                    ms = if t < 2 { 100 } else { t * 10 };
                    transparente = (c[0] & 1 != 0).then_some(c[3]);
                }
            }
            0x2C => {
                let (x, y, w, h) = (u16_en(d, pos), u16_en(d, pos + 2), u16_en(d, pos + 4), u16_en(d, pos + 6));
                let banderas = d.get(pos + 8).copied().unwrap_or(0);
                pos += 9;
                let local = paleta(&mut pos, banderas);
                let colores = if local.is_empty() { &global } else { &local };
                let minimo = d.get(pos).copied().unwrap_or(0);
                pos += 1;
                let comprimido = subbloques(d, &mut pos);
                let n = medidas(w as u32, h as u32)?;
                let mut indices = Vec::new();
                indices.try_reserve_exact(n).map_err(|_| String::from("sin memoria para el GIF"))?;
                indices.resize(n, transparente.unwrap_or(0));
                lzw(&comprimido, minimo, &mut indices);
                let antes = (quitar == 3).then(|| fondo.clone());
                // Las filas de un entrelazado vienen en cuatro pasadas.
                let filas: Vec<usize> = if banderas & 0x40 != 0 {
                    [(0, 8), (4, 8), (2, 4), (1, 2)].iter().flat_map(|&(de, paso)| (de..h).step_by(paso)).collect()
                } else {
                    (0..h).collect()
                };
                let visto = w.min((ancho as usize).saturating_sub(x));
                for (k, &fila) in filas.iter().enumerate() {
                    if y + fila >= alto as usize {
                        continue;
                    }
                    let destino = (y + fila) * ancho as usize + x;
                    for i in 0..visto {
                        let v = indices[k * w + i];
                        if Some(v) != transparente {
                            fondo[destino + i] = colores.get(usize::from(v)).copied().unwrap_or(0xFF00_0000);
                        }
                    }
                }
                if !agregar(&mut cuadros, &fondo, ms) {
                    break;
                }
                if quitar == 2 {
                    for fila in y..(y + h).min(alto as usize) {
                        let destino = fila * ancho as usize + x;
                        if visto > 0 {
                            fondo[destino..destino + visto].fill(0);
                        }
                    }
                } else if let Some(a) = antes {
                    fondo = a;
                }
                (ms, quitar, transparente) = (100, 0, None);
            }
            0x3B => break,
            _ => {}
        }
    }
    if cuadros.is_empty() {
        return Err(String::from("GIF sin imagen"));
    }
    if cuadros.len() == 1 {
        cuadros[0].ms = 0;
    }
    Ok(Imagenes { ancho, alto, cuadros })
}
