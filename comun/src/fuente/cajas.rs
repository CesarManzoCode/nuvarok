//! Cajas, bloques y los demás signos del juego de líneas: se trazan al
//! compilar.

use super::ALTO;

/// Brazos de U+2500 a U+257F, dos bits cada uno (arriba, abajo, izquierda,
/// derecha): 0 ninguno, 1 fino, 2 grueso, 3 doble.
const BRAZOS: [u8; 128] = [
    0x50, 0xa0, 0x05, 0x0a, 0x50, 0xa0, 0x05, 0x0a, 0x50, 0xa0, 0x05, 0x0a, 0x44, 0x84, 0x48, 0x88,
    0x14, 0x24, 0x18, 0x28, 0x41, 0x81, 0x42, 0x82, 0x11, 0x21, 0x12, 0x22, 0x45, 0x85, 0x46, 0x49,
    0x4a, 0x86, 0x89, 0x8a, 0x15, 0x25, 0x16, 0x19, 0x1a, 0x26, 0x29, 0x2a, 0x54, 0x64, 0x94, 0xa4,
    0x58, 0x68, 0x98, 0xa8, 0x51, 0x61, 0x91, 0xa1, 0x52, 0x62, 0x92, 0xa2, 0x55, 0x65, 0x95, 0xa5,
    0x56, 0x59, 0x5a, 0x66, 0x96, 0x69, 0x99, 0xa6, 0xa9, 0x6a, 0x9a, 0xaa, 0x50, 0xa0, 0x05, 0x0a,
    0xf0, 0x0f, 0xc4, 0x4c, 0xcc, 0x34, 0x1c, 0x3c, 0xc1, 0x43, 0xc3, 0x31, 0x13, 0x33, 0xc5, 0x4f,
    0xcf, 0x35, 0x1f, 0x3f, 0xf4, 0x5c, 0xfc, 0xf1, 0x53, 0xf3, 0xf5, 0x5f, 0xff, 0x44, 0x14, 0x11,
    0x41, 0x00, 0x00, 0x00, 0x10, 0x01, 0x40, 0x04, 0x20, 0x02, 0x80, 0x08, 0x90, 0x09, 0x60, 0x06,
];

/// Los que no son cajas ni bloques, en el orden de `otro`.
const OTROS: [char; 11] = ['◆', '≤', '≥', 'π', '≠', '⎺', '⎻', '⎼', '⎽', '↑', '↓'];
const CAJAS: usize = 160;
const TOTAL: usize = CAJAS + 11;

/// Pinta (o borra) el rectángulo `[x0, x1) × [y0, y1)`.
const fn caja(g: &mut [u8; ALTO], x0: usize, x1: usize, y0: usize, y1: usize, poner: bool) {
    let mut y = y0;
    while y < y1 && y < ALTO {
        let mut x = x0;
        while x < x1 && x < 8 {
            if poner {
                g[y] |= 0x80 >> x;
            } else {
                g[y] &= !(0x80 >> x);
            }
            x += 1;
        }
        y += 1;
    }
}

const fn lineas(brazos: u8) -> [u8; ALTO] {
    let (u, d, l, r) = (brazos & 3, brazos >> 2 & 3, brazos >> 4 & 3, brazos >> 6 & 3);
    let mut g = [0u8; ALTO];
    // Los dobles: una banda de tres a la que se le vacía el centro.
    if u == 3 {
        caja(&mut g, 2, 5, 0, 9, true);
    }
    if d == 3 {
        caja(&mut g, 2, 5, 6, 16, true);
    }
    if l == 3 {
        caja(&mut g, 0, 5, 6, 9, true);
    }
    if r == 3 {
        caja(&mut g, 2, 8, 6, 9, true);
    }
    if u == 3 {
        caja(&mut g, 3, 4, 0, 8, false);
    }
    if d == 3 {
        caja(&mut g, 3, 4, 7, 16, false);
    }
    if l == 3 {
        caja(&mut g, 0, 4, 7, 8, false);
    }
    if r == 3 {
        caja(&mut g, 3, 8, 7, 8, false);
    }
    // Los sencillos llegan hasta la línea más lejana de un cruce doble.
    let ancho_h = if l == 3 || r == 3 { 1 } else { 0 };
    let ancho_v = if u == 3 || d == 3 { 1 } else { 0 };
    if u == 1 || u == 2 {
        caja(&mut g, 3, 3 + u as usize, 0, 8 + ancho_h + (u == 2) as usize, true);
    }
    if d == 1 || d == 2 {
        caja(&mut g, 3, 3 + d as usize, 7 - ancho_h, 16, true);
    }
    if l == 1 || l == 2 {
        caja(&mut g, 0, 4 + ancho_v + (l == 2) as usize, 7, 7 + l as usize, true);
    }
    if r == 1 || r == 2 {
        caja(&mut g, 3 - ancho_v, 8, 7, 7 + r as usize, true);
    }
    g
}

/// Las discontinuas: se abren huecos en la línea entera.
const fn discontinua(mut g: [u8; ALTO], partes: usize, vertical: bool) -> [u8; ALTO] {
    let largo = if vertical { ALTO } else { 8 };
    let paso = largo / partes;
    let mut i = 0;
    while i < partes {
        let fin = (i + 1) * paso;
        if vertical {
            caja(&mut g, 0, 8, fin - 1, fin, false);
        } else {
            caja(&mut g, fin - 1, fin, 0, ALTO, false);
        }
        i += 1;
    }
    g
}

const fn trazo(n: usize) -> [u8; ALTO] {
    let mut g = lineas(BRAZOS[n]);
    match n {
        0x04..=0x0b => {
            let partes = if n < 0x08 { 3 } else { 4 };
            return discontinua(g, partes, n & 2 != 0);
        }
        0x4c..=0x4f => return discontinua(g, 2, n >= 0x4e),
        // Las esquinas redondas: se quita el vértice y se une en diagonal.
        0x6d..=0x70 => {
            let (abajo, derecha) = (n == 0x6d || n == 0x6e, n == 0x6d || n == 0x70);
            let x = if derecha { 4 } else { 2 };
            let y = if abajo { 8 } else { 6 };
            caja(&mut g, 3, 4, 7, 8, false);
            caja(&mut g, x, x + 1, 7, 8, false);
            caja(&mut g, 3, 4, y, y + 1, false);
            caja(&mut g, x, x + 1, y, y + 1, true);
        }
        0x71..=0x73 => {
            let mut y = 0;
            while y < ALTO {
                if n != 0x72 {
                    caja(&mut g, 7 - y / 2, 8 - y / 2, y, y + 1, true);
                }
                if n != 0x71 {
                    caja(&mut g, y / 2, y / 2 + 1, y, y + 1, true);
                }
                y += 1;
            }
        }
        _ => {}
    }
    g
}

/// Cuartos de los bloques U+2596 a U+259F: 1 arriba izquierda, 2 arriba
/// derecha, 4 abajo izquierda, 8 abajo derecha.
const CUARTOS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];

/// Los bloques, con `n` contado desde U+2580.
const fn bloque(n: usize) -> [u8; ALTO] {
    let mut g = [0u8; ALTO];
    match n {
        0x00 => caja(&mut g, 0, 8, 0, 8, true),
        0x01..=0x08 => caja(&mut g, 0, 8, 16 - 2 * n, 16, true),
        0x09..=0x0f => caja(&mut g, 0, 16 - n, 0, 16, true),
        0x10 => caja(&mut g, 4, 8, 0, 16, true),
        0x11..=0x13 => {
            let mut y = 0;
            while y < ALTO {
                g[y] = match (n, y % 2) {
                    (0x11, 0) => 0x88,
                    (0x11, _) => 0x22,
                    (0x12, 0) => 0xaa,
                    (0x12, _) => 0x55,
                    (_, 0) => 0x77,
                    _ => 0xdd,
                };
                y += 1;
            }
        }
        0x14 => caja(&mut g, 0, 8, 0, 2, true),
        0x15 => caja(&mut g, 7, 8, 0, 16, true),
        _ => {
            let c = CUARTOS[n - 0x16];
            let mut i = 0;
            while i < 4 {
                if c & 1 << i != 0 {
                    let (x, y) = (i % 2 * 4, i / 2 * 8);
                    caja(&mut g, x, x + 4, y, y + 8, true);
                }
                i += 1;
            }
        }
    }
    g
}

const fn otro(n: usize) -> [u8; ALTO] {
    let mut g = [0u8; ALTO];
    let filas: &[u8] = match n {
        0 => &[0, 0, 0, 0, 0, 0x10, 0x38, 0x7c, 0xfe, 0x7c, 0x38, 0x10],
        1 => &[0, 0, 0, 0, 0x06, 0x18, 0x60, 0x18, 0x06, 0, 0x7e],
        2 => &[0, 0, 0, 0, 0x60, 0x18, 0x06, 0x18, 0x60, 0, 0x7e],
        3 => &[0, 0, 0, 0, 0, 0, 0x7e, 0x24, 0x24, 0x24, 0x24, 0x44, 0x42],
        4 => &[0, 0, 0, 0, 0x04, 0x08, 0x7e, 0x10, 0x7e, 0x20, 0x40],
        5..=8 => {
            let y = [1, 4, 10, 13][n - 5];
            g[y] = 0xff;
            return g;
        }
        9 => &[0, 0, 0, 0x10, 0x38, 0x54, 0x92, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10],
        _ => &[0, 0, 0, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x92, 0x54, 0x38, 0x10],
    };
    let mut y = 0;
    while y < filas.len() {
        g[y] = filas[y];
        y += 1;
    }
    g
}

const fn construir() -> [[u8; ALTO]; TOTAL] {
    let mut t = [[0u8; ALTO]; TOTAL];
    let mut i = 0;
    while i < TOTAL {
        t[i] = if i < 128 {
            trazo(i)
        } else if i < CAJAS {
            bloque(i - 128)
        } else {
            otro(i - CAJAS)
        };
        i += 1;
    }
    t
}

static TABLA: [[u8; ALTO]; TOTAL] = construir();

pub(super) fn glifo(c: char) -> Option<&'static [u8; ALTO]> {
    let n = u32::from(c);
    let i = match n {
        0x2500..=0x259f => (n - 0x2500) as usize,
        _ => CAJAS + OTROS.iter().position(|o| *o == c)?,
    };
    TABLA.get(i)
}
