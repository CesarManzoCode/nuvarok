//! Los colores de los documentos llevados a RGB (PDF 32000-1 §10.3; PostScript
//! Language Reference, §7.2).

use crate::numeros::{a_byte, exponencial, logaritmo, piso, potencia};

pub fn de_gris(g: f64) -> [u8; 3] {
    let v = a_byte(g);
    [v, v, v]
}

pub fn de_rgb(r: f64, g: f64, b: f64) -> [u8; 3] {
    [a_byte(r), a_byte(g), a_byte(b)]
}

pub fn de_cmyk(c: f64, m: f64, y: f64, k: f64) -> [u8; 3] {
    let k = k.clamp(0.0, 1.0);
    let una = |v: f64| a_byte(1.0 - (v.clamp(0.0, 1.0) + k).min(1.0));
    [una(c), una(m), una(y)]
}

/// Tono, saturación y brillo (`sethsbcolor`).
pub fn de_hsb(h: f64, s: f64, v: f64) -> [u8; 3] {
    let h = (h - piso(h)) * 6.0;
    let i = piso(h);
    let f = h - i;
    let (s, v) = (s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match i as i32 % 6 {
        0 => de_rgb(v, t, p),
        1 => de_rgb(q, v, p),
        2 => de_rgb(p, v, t),
        3 => de_rgb(p, q, v),
        4 => de_rgb(t, p, v),
        _ => de_rgb(v, p, q),
    }
}

/// La curva de sRGB.
fn sreg(v: f64) -> f64 {
    if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * exponencial(logaritmo(v) / 2.4) - 0.055 }
}

/// CIE 1931 XYZ (con el blanco D65) a sRGB.
pub fn de_xyz(x: f64, y: f64, z: f64) -> [u8; 3] {
    let r = 3.2406 * x - 1.5372 * y - 0.4986 * z;
    let g = -0.9689 * x + 1.8758 * y + 0.0415 * z;
    let b = 0.0557 * x - 0.2040 * y + 1.0570 * z;
    de_rgb(sreg(r.max(0.0)), sreg(g.max(0.0)), sreg(b.max(0.0)))
}

/// CIE L*a*b* con su blanco (PDF 32000-1 §8.6.5.4), adaptado al de sRGB por
/// escala.
pub fn de_lab(l: f64, a: f64, b: f64, blanco: [f64; 3]) -> [u8; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let g = |t: f64| if t >= 6.0 / 29.0 { potencia(t, 3.0) } else { 108.0 / 841.0 * (t - 4.0 / 29.0) };
    let _ = blanco;
    de_xyz(0.9505 * g(fx), g(fy), 1.0890 * g(fz))
}
