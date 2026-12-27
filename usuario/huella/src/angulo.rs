//! Trigonometría entera: el ángulo en 256 partes de la vuelta, con 0 hacia +x y
//! creciendo hacia +y.

/// Seno por 256 del primer cuadrante, de 0 a 64.
const SENO: [i16; 65] = [
    0, 6, 13, 19, 25, 31, 38, 44, 50, 56, 62, 68, 74, 80, 86, 92, 98, 104, 109, 115, 121, 126, 132, 137, 142, 147, 152, 157, 162,
    167, 172, 177, 181, 185, 190, 194, 198, 202, 206, 209, 213, 216, 220, 223, 226, 229, 231, 234, 237, 239, 241, 243, 245, 247,
    248, 250, 251, 252, 253, 254, 255, 255, 256, 256, 256,
];

/// Seno por 256.
pub fn seno(a: u8) -> i32 {
    let (cuadrante, r) = (a / 64, usize::from(a % 64));
    i32::from(match cuadrante {
        0 => SENO[r],
        1 => SENO[64 - r],
        2 => -SENO[r],
        _ => -SENO[64 - r],
    })
}

/// Coseno por 256.
pub fn coseno(a: u8) -> i32 {
    seno(a.wrapping_add(64))
}

/// El ángulo del vector: el que más se proyecta sobre él, entre los 256.
pub fn arco(y: i64, x: i64) -> u8 {
    if x == 0 && y == 0 {
        return 0;
    }
    // Primer cuadrante por búsqueda binaria de la tangente.
    let (ax, ay) = (x.unsigned_abs(), y.unsigned_abs());
    let (mut bajo, mut alto) = (0u8, 64u8);
    while bajo < alto {
        let medio = (bajo + alto).div_ceil(2);
        let c = coseno(medio) as u128;
        let s = seno(medio) as u128;
        if u128::from(ay) * c >= u128::from(ax) * s {
            bajo = medio;
        } else {
            alto = medio - 1;
        }
    }
    match (x >= 0, y >= 0) {
        (true, true) => bajo,
        (false, true) => 128u8.wrapping_sub(bajo),
        (false, false) => 128u8.wrapping_add(bajo),
        (true, false) => 0u8.wrapping_sub(bajo),
    }
}

/// La menor diferencia entre dos ángulos (0 a 128).
pub fn diferencia(a: u8, b: u8) -> u8 {
    let d = a.wrapping_sub(b);
    d.min(0u8.wrapping_sub(d))
}
