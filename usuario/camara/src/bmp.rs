//! Una imagen BGRX como archivo BMP de 32 bits (BITMAPFILEHEADER y
//! BITMAPINFOHEADER, con la altura negativa: la primera línea es la de arriba).

use alloc::vec::Vec;

const CABECERA: usize = 14 + 40;

/// `pixeles` son `ancho * alto * 4` bytes, B G R X. `None` si las medidas no
/// cuadran con ellos.
pub fn de_bgrx(ancho: u32, alto: u32, linea: u32, pixeles: &[u8]) -> Option<Vec<u8>> {
    let util = usize::try_from(ancho).ok()?.checked_mul(4)?;
    let paso = if linea == 0 { util } else { usize::try_from(linea).ok()?.max(util) };
    let filas = usize::try_from(alto).ok()?;
    let imagen = util.checked_mul(filas)?;
    if imagen == 0 || pixeles.len() < paso.checked_mul(filas - 1)?.checked_add(util)? {
        return None;
    }
    let total = u32::try_from(imagen.checked_add(CABECERA)?).ok()?;
    let mut b = Vec::with_capacity(total as usize);
    b.extend_from_slice(b"BM");
    for v in [total, 0, CABECERA as u32, 40, ancho, (alto as i32).wrapping_neg() as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    // Un plano y 32 bits por píxel.
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    // Sin compresión, el tamaño de la imagen y 96 puntos por pulgada.
    for v in [0u32, imagen as u32, 3780, 3780, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for fila in 0..filas {
        b.extend_from_slice(pixeles.get(fila * paso..fila * paso + util)?);
    }
    Some(b)
}
