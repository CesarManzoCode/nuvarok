//! PNG y APNG: la descompresión es la de `rasterizar`; los cuadros de una animación
//! se arman como un PNG cada uno y se componen aquí.

use alloc::string::String;
use alloc::vec::Vec;

use dibujo::mezclar;
use rasterizar::png::descodificar;

use super::{Cuadro, Imagenes, agregar, lienzo, medidas};

const FIRMA: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn u32_en(d: &[u8], i: usize) -> u32 {
    d.get(i..i + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Los trozos: (tipo, cuerpo).
fn trozos(datos: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut resto = datos.get(8..).unwrap_or(&[]);
    core::iter::from_fn(move || {
        if resto.len() < 8 {
            return None;
        }
        let largo = u32_en(resto, 0) as usize;
        let tipo = &resto[4..8];
        let cuerpo = resto.get(8..8usize.saturating_add(largo)).unwrap_or(&resto[8..]);
        resto = resto.get(12usize.saturating_add(largo)..).unwrap_or(&[]);
        Some((tipo, cuerpo))
    })
}

pub(super) fn quieta(datos: &[u8]) -> Result<(u32, u32, Vec<u32>), String> {
    if let Some((t, c)) = trozos(datos).next()
        && t == b"IHDR"
    {
        medidas(u32_en(c, 0), u32_en(c, 4))?;
    }
    let img = descodificar(datos)?;
    let n = medidas(img.ancho, img.alto)?;
    let mut salida = lienzo(n)?;
    let gris = img.canales == 1;
    for (i, p) in salida.iter_mut().enumerate() {
        let a = img.alfa.as_ref().and_then(|a| a.get(i)).copied().unwrap_or(255);
        let rgb = if gris {
            [img.datos.get(i).copied().unwrap_or(0); 3]
        } else {
            img.datos.get(3 * i..3 * i + 3).map_or([0; 3], |p| [p[0], p[1], p[2]])
        };
        *p = u32::from(a) << 24 | u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2]);
    }
    Ok((img.ancho, img.alto, salida))
}

struct Control {
    ancho: u32,
    alto: u32,
    x: u32,
    y: u32,
    ms: u32,
    quitar: u8,
    mezclar: u8,
}

fn trozo(salida: &mut Vec<u8>, tipo: &[u8], cuerpo: &[u8]) {
    salida.extend_from_slice(&(cuerpo.len() as u32).to_be_bytes());
    salida.extend_from_slice(tipo);
    salida.extend_from_slice(cuerpo);
    // La suma no se comprueba al leer.
    salida.extend_from_slice(&[0; 4]);
}

pub(super) fn abrir(datos: &[u8]) -> Result<Imagenes, String> {
    if !trozos(datos).take_while(|t| t.0 != b"IDAT").any(|t| t.0 == b"acTL") {
        let (w, h, p) = quieta(datos)?;
        return Ok(Imagenes::quieta(w, h, p));
    }
    let mut cabecera: &[u8] = &[];
    let mut comunes: Vec<(&[u8], &[u8])> = Vec::new();
    let mut cuadros_de: Vec<(Control, Vec<u8>)> = Vec::new();
    for (tipo, c) in trozos(datos) {
        match tipo {
            b"IHDR" => cabecera = c,
            b"PLTE" | b"tRNS" => comunes.push((tipo, c)),
            b"fcTL" if c.len() >= 26 && cuadros_de.len() < super::MAX_CUADROS => {
                let par = |i: usize| u32::from(u16::from_be_bytes([c[i], c[i + 1]]));
                let den = if par(22) == 0 { 100 } else { par(22) };
                let control = Control {
                    ancho: u32_en(c, 4),
                    alto: u32_en(c, 8),
                    x: u32_en(c, 12),
                    y: u32_en(c, 16),
                    ms: (par(20) * 1000 / den).max(10),
                    quitar: c[24],
                    mezclar: c[25],
                };
                cuadros_de.push((control, Vec::new()));
            }
            // Un IDAT antes del primer fcTL es la imagen de quien no anima.
            b"IDAT" => {
                if let Some(u) = cuadros_de.last_mut() {
                    u.1.extend_from_slice(c);
                }
            }
            b"fdAT" => {
                if let Some(u) = cuadros_de.last_mut() {
                    u.1.extend_from_slice(c.get(4..).unwrap_or(&[]));
                }
            }
            b"IEND" => break,
            _ => {}
        }
    }
    if cabecera.len() < 13 {
        return Err(String::from("PNG dañado: sin IHDR"));
    }
    let (ancho, alto) = (u32_en(cabecera, 0), u32_en(cabecera, 4));
    let mut fondo = lienzo(medidas(ancho, alto)?)?;
    let mut cuadros: Vec<Cuadro> = Vec::new();
    for (k, (c, comprimido)) in cuadros_de.iter().enumerate() {
        if c.ancho == 0 || c.alto == 0 || u64::from(c.x) + u64::from(c.ancho) > u64::from(ancho) || u64::from(c.y) + u64::from(c.alto) > u64::from(alto)
        {
            break;
        }
        let mut png = Vec::from(FIRMA);
        let mut ihdr = cabecera[..13].to_vec();
        ihdr[0..4].copy_from_slice(&c.ancho.to_be_bytes());
        ihdr[4..8].copy_from_slice(&c.alto.to_be_bytes());
        trozo(&mut png, b"IHDR", &ihdr);
        for (tipo, cuerpo) in &comunes {
            trozo(&mut png, tipo, cuerpo);
        }
        trozo(&mut png, b"IDAT", comprimido);
        trozo(&mut png, b"IEND", &[]);
        let Ok((w, h, pixeles)) = quieta(&png) else { break };
        // Quitar «a lo de antes» en el primero es quitar a transparente.
        let quitar = if k == 0 && c.quitar == 2 { 1 } else { c.quitar };
        let antes = if quitar == 2 { Some(fondo.clone()) } else { None };
        for y in 0..h as usize {
            let d = (c.y as usize + y) * ancho as usize + c.x as usize;
            let origen = &pixeles[y * w as usize..(y + 1) * w as usize];
            for (d, &o) in fondo[d..d + w as usize].iter_mut().zip(origen) {
                *d = if c.mezclar == 0 { o } else { mezclar(*d, o, 255) };
            }
        }
        if !agregar(&mut cuadros, &fondo, c.ms) {
            break;
        }
        match quitar {
            1 => {
                for y in 0..h as usize {
                    let d = (c.y as usize + y) * ancho as usize + c.x as usize;
                    fondo[d..d + w as usize].fill(0);
                }
            }
            2 => {
                if let Some(a) = antes {
                    fondo = a;
                }
            }
            _ => {}
        }
    }
    if cuadros.is_empty() {
        let (w, h, p) = quieta(datos)?;
        return Ok(Imagenes::quieta(w, h, p));
    }
    Ok(Imagenes { ancho, alto, cuadros })
}
