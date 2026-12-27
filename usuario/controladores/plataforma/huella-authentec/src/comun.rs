//! Lo que comparten varios AuthenTec: escribir registros, desempaquetar
//! franjas de 4 bits por punto y juntarlas.

use alloc::vec;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::Enlace;

pub const ENTRADA: u8 = 0x81;
pub const SALIDA: u8 = 0x02;
pub const PLAZO: u32 = 4000;
/// Pares que caben en un envío.
const PARES_POR_ENVIO: usize = 16;
const ALTO_MAXIMO: usize = 2000;

/// Escribe pares (registro, valor); el registro 0 solo separa los envíos.
pub fn registros(e: &Enlace, pares: &[(u8, u8)]) -> Result<(), Fallo> {
    for tramo in pares.split(|&(r, _)| r == 0) {
        for envio in tramo.chunks(PARES_POR_ENVIO) {
            let d: Vec<u8> = envio.iter().flat_map(|&(r, v)| [r, v]).collect();
            e.escribir(SALIDA, &d)?;
        }
    }
    Ok(())
}

pub async fn leer(e: &Enlace, largo: usize) -> Result<Vec<u8>, Fallo> {
    e.leer(ENTRADA, largo, PLAZO).await
}

/// Lee y exige al menos `largo` bytes.
pub async fn exactos(e: &Enlace, largo: usize) -> Result<Vec<u8>, Fallo> {
    let d = leer(e, largo).await?;
    if d.len() < largo {
        return Err(Fallo::protocolo(alloc::format!("el lector AuthenTec mandó {} bytes de {}", d.len(), largo)));
    }
    Ok(d)
}

/// Saca lo que haya quedado en la entrada.
pub async fn vaciar(e: &Enlace, largo: usize) -> Result<(), Fallo> {
    for _ in 0..32 {
        match e.leer(ENTRADA, largo, 100).await {
            Ok(v) if !v.is_empty() => {}
            Ok(_) => break,
            Err(f) if f.causa == Causa::PlazoVencido => break,
            Err(f) => return Err(f),
        }
    }
    Ok(())
}

/// Cuánto suman las mitades de cada byte.
pub fn suma(datos: &[u8]) -> u32 {
    datos.iter().map(|&b| u32::from(b & 0x0f) + u32::from(b >> 4)).sum()
}

/// De una franja por columnas, con dos puntos por byte, a filas de 8 bits.
pub fn franja(datos: &[u8], ancho: usize, alto: usize) -> Vec<u8> {
    let mut v = vec![0; ancho * alto];
    for (x, columna) in datos.chunks_exact(alto / 2).take(ancho).enumerate() {
        for (i, &b) in columna.iter().enumerate() {
            v[2 * i * ancho + x] = (b & 0x0f) * 17;
            v[(2 * i + 1) * ancho + x] = (b >> 4) * 17;
        }
    }
    v
}

/// Junta franjas cuyo corrimiento respecto de la anterior da el sensor.
pub fn juntar(franjas: &[(i8, i8, Vec<u8>)], ancho_franja: usize, alto_franja: usize, ancho: usize) -> Imagen {
    let mut puestos = Vec::with_capacity(franjas.len());
    let (mut x, mut y) = (((ancho - ancho_franja) / 2) as i32, 0i32);
    for (i, f) in franjas.iter().enumerate() {
        if i != 0 {
            x = x.saturating_add(i32::from(f.0));
            y = y.saturating_add(i32::from(f.1));
        }
        puestos.push((x, y));
    }
    let arriba = puestos.iter().map(|p| p.1).min().unwrap_or(0);
    let abajo = puestos.iter().map(|p| p.1).max().unwrap_or(0);
    let alto = (abajo.saturating_sub(arriba) as usize + alto_franja).min(ALTO_MAXIMO);
    let mut im = vec![0; ancho * alto];
    for (&(x, y), f) in puestos.iter().zip(franjas) {
        for (fila, linea) in f.2.chunks_exact(ancho_franja).enumerate() {
            let v = (y - arriba) as usize + fila;
            for (col, &p) in linea.iter().enumerate() {
                let h = x.saturating_add(col as i32);
                if v < alto && h >= 0 && (h as usize) < ancho {
                    im[v * ancho + h as usize] = p;
                }
            }
        }
    }
    Imagen::nueva(ancho, alto, im)
}
