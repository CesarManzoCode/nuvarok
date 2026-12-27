//! PNG (RFC 2083): todos los tipos de color y profundidades, los cinco filtros,
//! transparencia (`tRNS` y canal alfa) y entrelazado Adam7.

use alloc::string::String;
use alloc::vec::Vec;

use crate::imagen::{Imagen, pixeles, reservar};

const FIRMA: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Las pasadas de Adam7: (x inicial, y inicial, paso en x, paso en y).
const ADAM7: [(u32, u32, u32, u32); 7] =
    [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];

struct Cabecera {
    ancho: u32,
    alto: u32,
    bits: u8,
    color: u8,
    entrelazado: bool,
}

impl Cabecera {
    fn muestras_por_pixel(&self) -> usize {
        match self.color {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            _ => 4,
        }
    }

    fn bytes_de_fila(&self, ancho: u32) -> usize {
        (ancho as usize * self.muestras_por_pixel() * usize::from(self.bits)).div_ceil(8)
    }
}

fn mal(que: &str) -> String {
    alloc::format!("PNG dañado: {}", que)
}

pub fn descodificar(datos: &[u8]) -> Result<Imagen, String> {
    let mut resto = datos.strip_prefix(&FIRMA).ok_or_else(|| mal("sin su firma"))?;
    let mut cabecera = None;
    let mut paleta: Vec<[u8; 3]> = Vec::new();
    let mut transparencia: Vec<u8> = Vec::new();
    let mut comprimido = Vec::new();
    while resto.len() >= 8 {
        let largo = u32::from_be_bytes([resto[0], resto[1], resto[2], resto[3]]) as usize;
        let tipo = [resto[4], resto[5], resto[6], resto[7]];
        let cuerpo = resto.get(8..8usize.saturating_add(largo));
        // Un último trozo cortado no impide ver lo que llegó.
        let cuerpo = cuerpo.unwrap_or(&resto[8..]);
        match &tipo {
            b"IHDR" => {
                let c: &[u8; 13] = cuerpo.first_chunk().ok_or_else(|| mal("IHDR corto"))?;
                let ancho = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
                let alto = u32::from_be_bytes([c[4], c[5], c[6], c[7]]);
                let (bits, color) = (c[8], c[9]);
                let valido = match color {
                    0 => matches!(bits, 1 | 2 | 4 | 8 | 16),
                    3 => matches!(bits, 1 | 2 | 4 | 8),
                    2 | 4 | 6 => matches!(bits, 8 | 16),
                    _ => false,
                };
                if !valido || c[10] != 0 || c[11] != 0 || c[12] > 1 {
                    return Err(mal("un tipo de imagen que no existe"));
                }
                cabecera = Some(Cabecera { ancho, alto, bits, color, entrelazado: c[12] == 1 });
            }
            b"PLTE" => paleta = cuerpo.chunks_exact(3).take(256).map(|p| [p[0], p[1], p[2]]).collect(),
            b"tRNS" => transparencia = cuerpo.to_vec(),
            b"IDAT" => {
                comprimido.try_reserve(cuerpo.len()).map_err(|_| String::from("sin memoria para el PNG"))?;
                comprimido.extend_from_slice(cuerpo);
            }
            b"IEND" => break,
            _ => {}
        }
        resto = resto.get(12usize.saturating_add(largo)..).unwrap_or(&[]);
    }
    let c = cabecera.ok_or_else(|| mal("sin IHDR"))?;
    pixeles(c.ancho, c.alto)?;
    if c.color == 3 && paleta.is_empty() {
        return Err(mal("de paleta y sin PLTE"));
    }
    let pasadas: &[(u32, u32, u32, u32)] = if c.entrelazado { &ADAM7 } else { &[(0, 0, 1, 1)] };
    let medidas = |p: &(u32, u32, u32, u32)| (c.ancho.saturating_sub(p.0).div_ceil(p.2), c.alto.saturating_sub(p.1).div_ceil(p.3));
    let total: usize = pasadas
        .iter()
        .map(|p| {
            let (w, h) = medidas(p);
            if w == 0 || h == 0 { 0 } else { (c.bytes_de_fila(w) + 1) * h as usize }
        })
        .sum();
    // Tras la cabecera zlib (RFC 1950), deflate crudo; la suma final no se mira.
    let cuerpo = comprimido.get(2..).ok_or_else(|| mal("sin datos"))?;
    let mut crudo = Vec::new();
    crudo.try_reserve_exact(total).map_err(|_| String::from("sin memoria para el PNG"))?;
    let inflado = compresion::zlib::inflar(cuerpo, &mut crudo, total.saturating_add(1 << 16));
    if let Err(e) = inflado
        && crudo.len() < total
    {
        return Err(mal(e));
    }
    if crudo.len() < total {
        return Err(mal("le faltan filas"));
    }

    let gris = c.color == 0 || c.color == 4 || (c.color == 3 && paleta.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
    let con_alfa = matches!(c.color, 4 | 6) || !transparencia.is_empty();
    let mut img = Imagen::nueva(c.ancho, c.alto, if gris { 1 } else { 3 })?;
    if con_alfa {
        let mut a = reservar(c.ancho as usize * c.alto as usize)?;
        a.fill(255);
        img.alfa = Some(a);
    }
    // El color transparente de `tRNS` en grises y RGB, en la escala de las muestras.
    let par = |i: usize| transparencia.get(2 * i..2 * i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let clave_gris = par(0);
    let clave_rgb = (par(0), par(1), par(2));

    let bpp = (c.muestras_por_pixel() * usize::from(c.bits)).div_ceil(8);
    let mut pos = 0;
    for p in pasadas {
        let (w, h) = medidas(p);
        if w == 0 || h == 0 {
            continue;
        }
        let largo = c.bytes_de_fila(w);
        let mut anterior = alloc::vec![0u8; largo];
        for fila in 0..h {
            let filtro = crudo[pos];
            let mut linea = crudo[pos + 1..pos + 1 + largo].to_vec();
            pos += largo + 1;
            desfiltrar(filtro, &mut linea, &anterior, bpp)?;
            let y = p.1 + fila * p.3;
            for k in 0..w {
                let x = p.0 + k * p.2;
                let muestra = |i: usize| -> u16 {
                    let n = k as usize * c.muestras_por_pixel() + i;
                    match c.bits {
                        16 => u16::from_be_bytes([linea[2 * n], linea[2 * n + 1]]),
                        8 => u16::from(linea[n]),
                        b => {
                            let b = usize::from(b);
                            let bit = n * b;
                            u16::from(linea[bit / 8] >> (8 - b - bit % 8)) & ((1 << b) - 1)
                        }
                    }
                };
                let a_ocho = |v: u16| -> u8 {
                    match c.bits {
                        16 => (v >> 8) as u8,
                        8 => v as u8,
                        b => (u32::from(v) * 255 / ((1u32 << b) - 1)) as u8,
                    }
                };
                let (rgb, alfa) = match c.color {
                    0 => {
                        let v = muestra(0);
                        ([a_ocho(v); 3], if clave_gris == Some(v) { 0 } else { 255 })
                    }
                    2 => {
                        let v = [muestra(0), muestra(1), muestra(2)];
                        let t = clave_rgb == (Some(v[0]), Some(v[1]), Some(v[2]));
                        ([a_ocho(v[0]), a_ocho(v[1]), a_ocho(v[2])], if t { 0 } else { 255 })
                    }
                    3 => {
                        let v = usize::from(muestra(0));
                        (paleta.get(v).copied().unwrap_or([0; 3]), transparencia.get(v).copied().unwrap_or(255))
                    }
                    4 => ([a_ocho(muestra(0)); 3], a_ocho(muestra(1))),
                    _ => ([a_ocho(muestra(0)), a_ocho(muestra(1)), a_ocho(muestra(2))], a_ocho(muestra(3))),
                };
                let i = y as usize * c.ancho as usize + x as usize;
                if gris {
                    img.datos[i] = rgb[0];
                } else {
                    img.datos[3 * i..3 * i + 3].copy_from_slice(&rgb);
                }
                if let Some(a) = &mut img.alfa {
                    a[i] = alfa;
                }
            }
            anterior = linea;
        }
    }
    Ok(img)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i32::from(a) + i32::from(b) - i32::from(c);
    let (pa, pb, pc) = ((p - i32::from(a)).abs(), (p - i32::from(b)).abs(), (p - i32::from(c)).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Deshace el filtro de una línea; `anterior` es la de arriba ya deshecha.
pub fn desfiltrar(filtro: u8, linea: &mut [u8], anterior: &[u8], bpp: usize) -> Result<(), String> {
    let bpp = bpp.max(1);
    match filtro {
        0 => {}
        1 => {
            for i in bpp..linea.len() {
                linea[i] = linea[i].wrapping_add(linea[i - bpp]);
            }
        }
        2 => {
            for (x, &a) in linea.iter_mut().zip(anterior) {
                *x = x.wrapping_add(a);
            }
        }
        3 => {
            for i in 0..linea.len() {
                let izquierda = if i >= bpp { linea[i - bpp] } else { 0 };
                let arriba = anterior.get(i).copied().unwrap_or(0);
                linea[i] = linea[i].wrapping_add(((u16::from(izquierda) + u16::from(arriba)) / 2) as u8);
            }
        }
        4 => {
            for i in 0..linea.len() {
                let (a, c) = if i >= bpp {
                    (linea[i - bpp], anterior.get(i - bpp).copied().unwrap_or(0))
                } else {
                    (0, 0)
                };
                let b = anterior.get(i).copied().unwrap_or(0);
                linea[i] = linea[i].wrapping_add(paeth(a, b, c));
            }
        }
        f => return Err(alloc::format!("filtro de PNG que no existe: {}", f)),
    }
    Ok(())
}
