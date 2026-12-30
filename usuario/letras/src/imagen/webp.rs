//! El contenedor de WebP: simple, extendido, con transparencia aparte y animado.

use alloc::string::String;
use alloc::vec::Vec;

use dibujo::mezclar;

use super::{Cuadro, Imagenes, agregar, lienzo, medidas, vp8, vp8l};

fn u24(d: &[u8], i: usize) -> u32 {
    d.get(i..i + 3).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], 0]))
}

/// Los trozos RIFF: (tipo, cuerpo).
fn trozos(mut resto: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    core::iter::from_fn(move || {
        if resto.len() < 8 {
            return None;
        }
        let largo = u32::from_le_bytes([resto[4], resto[5], resto[6], resto[7]]) as usize;
        let tipo = &resto[..4];
        let cuerpo = resto.get(8..8usize.saturating_add(largo)).unwrap_or(&resto[8..]);
        resto = resto.get(8usize.saturating_add(largo).saturating_add(largo & 1)..).unwrap_or(&[]);
        Some((tipo, cuerpo))
    })
}

/// La transparencia de un `ALPH` sobre los píxeles.
fn alfa(c: &[u8], w: usize, h: usize, pixeles: &mut [u32]) -> Result<(), String> {
    let Some((&cabecera, datos)) = c.split_first() else { return Ok(()) };
    let n = w * h;
    let mut a: Vec<u8> = match cabecera & 3 {
        0 => datos.iter().copied().take(n).collect(),
        1 => vp8l::sin_cabecera(datos, w as u32, h as u32)?.iter().map(|p| (p >> 8) as u8).collect(),
        _ => return Err(String::from("WebP: transparencia en un formato que no existe")),
    };
    a.resize(n, 255);
    let filtro = cabecera >> 2 & 3;
    if filtro != 0 {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let izq = if x > 0 { a[i - 1] } else if y > 0 { a[i - w] } else { 0 };
                let arriba = if y > 0 { a[i - w] } else { izq };
                let previsto = match filtro {
                    _ if y == 0 || x == 0 => {
                        if y == 0 { izq } else { arriba }
                    }
                    1 => izq,
                    2 => arriba,
                    _ => (i32::from(izq) + i32::from(arriba) - i32::from(a[i - w - 1])).clamp(0, 255) as u8,
                };
                a[i] = a[i].wrapping_add(previsto);
            }
        }
    }
    for (p, a) in pixeles.iter_mut().zip(a) {
        *p = (*p & 0x00FF_FFFF) | u32::from(a) << 24;
    }
    Ok(())
}

/// La imagen que forman unos trozos (`ALPH` y `VP8 `, o `VP8L`).
fn una<'a>(lista: impl Iterator<Item = (&'a [u8], &'a [u8])>) -> Result<(u32, u32, Vec<u32>), String> {
    let mut transparencia = None;
    for (tipo, c) in lista {
        match tipo {
            b"ALPH" => transparencia = Some(c),
            b"VP8 " => {
                let (w, h, mut p) = vp8::descodificar(c)?;
                if let Some(a) = transparencia {
                    alfa(a, w as usize, h as usize, &mut p)?;
                }
                return Ok((w, h, p));
            }
            b"VP8L" => return vp8l::descodificar(c),
            _ => {}
        }
    }
    Err(String::from("WebP sin imagen"))
}

pub(super) fn abrir(d: &[u8]) -> Result<Imagenes, String> {
    let cuerpo = d.get(12..).unwrap_or(&[]);
    let cabecera = trozos(cuerpo).find(|t| t.0 == b"VP8X").map(|t| t.1);
    let animado = cabecera.is_some_and(|c| c.first().is_some_and(|b| b & 2 != 0));
    let Some(c) = cabecera.filter(|_| animado) else {
        let (w, h, p) = una(trozos(cuerpo))?;
        return Ok(Imagenes::quieta(w, h, p));
    };
    let (ancho, alto) = (u24(c, 4) + 1, u24(c, 7) + 1);
    let mut fondo = lienzo(medidas(ancho, alto)?)?;
    let mut cuadros: Vec<Cuadro> = Vec::new();
    for (_, f) in trozos(cuerpo).filter(|t| t.0 == b"ANMF") {
        if f.len() < 16 {
            break;
        }
        let (x, y) = (u24(f, 0) as usize * 2, u24(f, 3) as usize * 2);
        let (ms, banderas) = (u24(f, 12).max(10), f[15]);
        let (w, h, p) = una(trozos(&f[16..]))?;
        let (w, h) = (w as usize, h as usize);
        if x + w > ancho as usize || y + h > alto as usize {
            break;
        }
        for fila in 0..h {
            let desde = (y + fila) * ancho as usize + x;
            for (d, &o) in fondo[desde..desde + w].iter_mut().zip(&p[fila * w..(fila + 1) * w]) {
                *d = if banderas & 2 != 0 { o } else { mezclar(*d, o, 255) };
            }
        }
        if !agregar(&mut cuadros, &fondo, ms) {
            break;
        }
        if banderas & 1 != 0 {
            for fila in 0..h {
                let desde = (y + fila) * ancho as usize + x;
                fondo[desde..desde + w].fill(0);
            }
        }
    }
    if cuadros.is_empty() {
        return Err(String::from("WebP animado sin cuadros"));
    }
    Ok(Imagenes { ancho, alto, cuadros })
}
