//! Conversión de color y separación en tintas.

use alloc::vec::Vec;

use crate::Pixel;

/// La luminosidad de un color sRGB (pesos de Rec. 601 en enteros).
pub fn gris(r: u8, g: u8, b: u8) -> u8 {
    let y = u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29;
    (y >> 8) as u8
}

/// Reescribe una fila de un formato en otro.
pub fn convertir(fila: &[u8], de: Pixel, a: Pixel, salida: &mut Vec<u8>) {
    salida.clear();
    match (de, a) {
        (Pixel::Rgb8, Pixel::Gris8) => salida.extend(fila.chunks_exact(3).map(|p| match p {
            [r, g, b] => gris(*r, *g, *b),
            _ => 255,
        })),
        (Pixel::Gris8, Pixel::Rgb8) => {
            for &v in fila {
                salida.extend_from_slice(&[v, v, v]);
            }
        }
        _ => salida.extend_from_slice(fila),
    }
}

/// Las cuatro tintas de una fila sRGB, cada una con su cobertura (0 = nada,
/// 255 = toda). El negro sale de la parte común de las tres (sustitución total del
/// componente gris), que ahorra tinta y da un negro limpio.
pub fn separar_cmyk(rgb: &[u8], cian: &mut Vec<u8>, magenta: &mut Vec<u8>, amarillo: &mut Vec<u8>, negro: &mut Vec<u8>) {
    cian.clear();
    magenta.clear();
    amarillo.clear();
    negro.clear();
    for p in rgb.chunks_exact(3) {
        let [r, g, b] = p else { continue };
        let (c, m, y) = (255 - *r, 255 - *g, 255 - *b);
        let k = c.min(m).min(y);
        cian.push(c - k);
        magenta.push(m - k);
        amarillo.push(y - k);
        negro.push(k);
    }
}
