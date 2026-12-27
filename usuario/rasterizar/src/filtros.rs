//! Los filtros de flujos de PDF y PostScript (PDF 32000-1 §7.4): Flate (RFC 1950 y
//! 1951), LZW, ASCII85, ASCIIHex, RunLength y los predictores. Ninguno pasa de su
//! tope y, ante datos dañados, dan lo que se pudo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Lo más que sale de un filtro.
pub const TOPE: usize = 512 << 20;

fn crecer(v: &mut Vec<u8>, n: usize, tope: usize) -> Result<(), String> {
    if v.len().saturating_add(n) > tope {
        return Err(format!("un flujo pasa de {} MiB", tope >> 20));
    }
    v.try_reserve(n).map_err(|_| String::from("sin memoria al descomprimir"))
}

/// Flate con su cabecera zlib (o sin ella, que algunos la omiten).
pub fn flate(datos: &[u8], tope: usize) -> Result<Vec<u8>, String> {
    let con_cabecera = datos.len() >= 2 && datos[0] & 0x0F == 8 && ((u16::from(datos[0]) << 8) | u16::from(datos[1])) % 31 == 0;
    let cuerpo = if con_cabecera { &datos[2..] } else { datos };
    let mut salida = Vec::new();
    if let Err(e) = compresion::zlib::inflar(cuerpo, &mut salida, tope)
        && salida.is_empty()
        && !cuerpo.is_empty()
    {
        return Err(String::from(e));
    }
    Ok(salida)
}

/// LZW con códigos de 9 a 12 bits (§7.4.4). `temprano`: el ancho crece un código
/// antes (`EarlyChange`).
pub fn lzw(datos: &[u8], temprano: bool, tope: usize) -> Result<Vec<u8>, String> {
    const LIMPIAR: u32 = 256;
    const FIN: u32 = 257;
    // Cada entrada: (la anterior, el byte que agrega, su largo).
    let mut tabla: Vec<(u16, u8, u32)> = (0..258).map(|i| (0, i as u8, 1)).collect();
    let mut salida = Vec::new();
    let (mut acumulado, mut cuenta) = (0u32, 0u32);
    let mut ancho = 9;
    let mut anterior: Option<u32> = None;
    let mut bytes = datos.iter();
    loop {
        while cuenta < ancho {
            let Some(&b) = bytes.next() else { return Ok(salida) };
            acumulado = acumulado << 8 | u32::from(b);
            cuenta += 8;
        }
        cuenta -= ancho;
        let codigo = (acumulado >> cuenta) & ((1 << ancho) - 1);
        if codigo == LIMPIAR {
            tabla.truncate(258);
            ancho = 9;
            anterior = None;
            continue;
        }
        if codigo == FIN {
            return Ok(salida);
        }
        // La cadena del código (o, si es el que se está por crear, la anterior y
        // su primer byte).
        let conocido = (codigo as usize) < tabla.len();
        let base = if conocido { codigo } else { anterior.filter(|_| codigo as usize == tabla.len()).ok_or("LZW dañado")? };
        let largo = tabla[base as usize].2 as usize;
        crecer(&mut salida, largo + 1, tope)?;
        let inicio = salida.len();
        salida.resize(inicio + largo, 0);
        let mut c = base as usize;
        for i in (0..largo).rev() {
            salida[inicio + i] = tabla[c].1;
            c = usize::from(tabla[c].0);
        }
        let primero = salida[inicio];
        if !conocido {
            salida.push(primero);
        }
        if let Some(a) = anterior
            && tabla.len() < 4096
        {
            let l = tabla[a as usize].2 + 1;
            tabla.push((a as u16, primero, l));
        }
        anterior = Some(codigo);
        let limite = tabla.len() + usize::from(temprano);
        ancho = match limite {
            0..512 => 9,
            512..1024 => 10,
            1024..2048 => 11,
            _ => 12,
        };
    }
}

/// ASCII85 (§7.4.3).
pub fn ascii85(datos: &[u8], tope: usize) -> Result<Vec<u8>, String> {
    let mut salida = Vec::new();
    let mut grupo = [0u8; 5];
    let mut n = 0;
    let datos = datos.strip_prefix(b"<~").unwrap_or(datos);
    for &b in datos {
        match b {
            b'~' => break,
            b'z' if n == 0 => {
                crecer(&mut salida, 4, tope)?;
                salida.extend_from_slice(&[0; 4]);
            }
            b'!'..=b'u' => {
                grupo[n] = b - b'!';
                n += 1;
                if n == 5 {
                    let v = grupo.iter().fold(0u64, |v, &d| v * 85 + u64::from(d));
                    crecer(&mut salida, 4, tope)?;
                    salida.extend_from_slice(&(v as u32).to_be_bytes());
                    n = 0;
                }
            }
            0 | 9 | 10 | 12 | 13 | 32 => {}
            _ => return Err(String::from("ASCII85 con un carácter que no lo es")),
        }
    }
    // El último grupo, incompleto, se completa con `u`.
    if n > 1 {
        grupo[n..].fill(84);
        let v = grupo.iter().fold(0u64, |v, &d| v * 85 + u64::from(d));
        crecer(&mut salida, 4, tope)?;
        salida.extend_from_slice(&(v as u32).to_be_bytes()[..n - 1]);
    }
    Ok(salida)
}

/// ASCIIHex (§7.4.2).
pub fn hexadecimal(datos: &[u8], tope: usize) -> Result<Vec<u8>, String> {
    let mut salida = Vec::new();
    let mut alto = None;
    for &b in datos {
        if b == b'>' {
            break;
        }
        let Some(d) = char::from(b).to_digit(16) else { continue };
        match alto.take() {
            None => alto = Some(d as u8),
            Some(a) => {
                crecer(&mut salida, 1, tope)?;
                salida.push(a << 4 | d as u8);
            }
        }
    }
    if let Some(a) = alto {
        salida.push(a << 4);
    }
    Ok(salida)
}

/// RunLength (§7.4.5).
pub fn tramos(datos: &[u8], tope: usize) -> Result<Vec<u8>, String> {
    let mut salida = Vec::new();
    let mut r = datos;
    while let Some((&n, resto)) = r.split_first() {
        match n {
            128 => break,
            0..=127 => {
                let m = (usize::from(n) + 1).min(resto.len());
                crecer(&mut salida, m, tope)?;
                salida.extend_from_slice(&resto[..m]);
                r = &resto[m..];
            }
            _ => {
                let Some((&b, resto)) = resto.split_first() else { break };
                let m = 257 - usize::from(n);
                crecer(&mut salida, m, tope)?;
                salida.resize(salida.len() + m, b);
                r = resto;
            }
        }
    }
    Ok(salida)
}

/// Deshace el predictor de Flate y LZW (§7.4.4.4).
pub fn predictor(datos: Vec<u8>, cual: i64, colores: usize, bits: usize, columnas: usize) -> Result<Vec<u8>, String> {
    if cual <= 1 {
        return Ok(datos);
    }
    if colores == 0 || colores > 32 || !matches!(bits, 1 | 2 | 4 | 8 | 16) || columnas == 0 || columnas > 1 << 20 {
        return Err(String::from("predictor con medidas imposibles"));
    }
    let fila = (columnas * colores * bits).div_ceil(8);
    let bpp = (colores * bits).div_ceil(8);
    if cual == 2 {
        // TIFF: cada muestra es la diferencia con la de su izquierda.
        let mut datos = datos;
        for linea in datos.chunks_mut(fila) {
            match bits {
                8 => {
                    for i in colores..linea.len() {
                        linea[i] = linea[i].wrapping_add(linea[i - colores]);
                    }
                }
                16 => {
                    for i in colores..linea.len() / 2 {
                        let j = i - colores;
                        let a = u16::from_be_bytes([linea[2 * j], linea[2 * j + 1]]);
                        let v = u16::from_be_bytes([linea[2 * i], linea[2 * i + 1]]).wrapping_add(a);
                        linea[2 * i..2 * i + 2].copy_from_slice(&v.to_be_bytes());
                    }
                }
                _ => {
                    let mascara = (1u8 << bits) - 1;
                    let total = linea.len() * 8 / bits;
                    let sacar = |l: &[u8], k: usize| (l[k * bits / 8] >> (8 - bits - k * bits % 8)) & mascara;
                    for k in colores..total {
                        let v = sacar(linea, k).wrapping_add(sacar(linea, k - colores)) & mascara;
                        let corr = 8 - bits - k * bits % 8;
                        linea[k * bits / 8] = linea[k * bits / 8] & !(mascara << corr) | v << corr;
                    }
                }
            }
        }
        return Ok(datos);
    }
    // PNG: cada fila lleva delante su filtro.
    let mut salida = Vec::new();
    salida.try_reserve_exact(datos.len()).map_err(|_| String::from("sin memoria al descomprimir"))?;
    let mut anterior = alloc::vec![0u8; fila];
    for trozo in datos.chunks(fila + 1) {
        let Some((&filtro, linea)) = trozo.split_first() else { break };
        let mut linea = linea.to_vec();
        linea.resize(fila, 0);
        crate::png::desfiltrar(filtro, &mut linea, &anterior, bpp)?;
        salida.extend_from_slice(&linea);
        anterior = linea;
    }
    Ok(salida)
}
