//! Funciones matemáticas en `f32` que `core` no trae.

pub const PI: f32 = core::f32::consts::PI;

/// Mayor entero no mayor que `x`.
pub fn piso(x: f32) -> i32 {
    let n = x as i32;
    if (n as f32) > x { n - 1 } else { n }
}

pub fn raiz(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    // Aproximación por el exponente y tres pasos de Newton.
    let mut y = f32::from_bits((x.to_bits() >> 1).wrapping_add(0x1fbd_1df5));
    for _ in 0..3 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// `x` debe ser positivo y normal.
pub fn log2(x: f32) -> f32 {
    let b = x.to_bits();
    let exponente = ((b >> 23) & 0xff) as i32 - 127;
    let m = f32::from_bits((b & 0x007f_ffff) | 0x3f80_0000);
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let serie = z * (1.0 + z2 * (1.0 / 3.0 + z2 * (0.2 + z2 * (1.0 / 7.0 + z2 * (1.0 / 9.0)))));
    exponente as f32 + serie * (2.0 * core::f32::consts::LOG2_E)
}

pub fn log10(x: f32) -> f32 {
    log2(x) * core::f32::consts::LOG10_2
}

pub fn exp2(x: f32) -> f32 {
    let x = x.clamp(-126.0, 127.0);
    let n = piso(x);
    let f = (x - n as f32) * core::f32::consts::LN_2;
    let mut termino = 1.0;
    let mut suma = 1.0;
    for i in 1..9 {
        termino *= f / i as f32;
        suma += termino;
    }
    suma * f32::from_bits(((n + 127) as u32) << 23)
}

/// Coseno de `x`, por la serie tras reducirlo a ±π.
pub fn coseno(x: f32) -> f32 {
    let vueltas = piso(x / (2.0 * PI) + 0.5);
    let r = x - vueltas as f32 * 2.0 * PI;
    let r2 = r * r;
    let mut termino = 1.0;
    let mut suma = 1.0;
    for i in 1..10 {
        termino *= -r2 / ((2 * i - 1) * (2 * i)) as f32;
        suma += termino;
    }
    suma
}

pub fn seno(x: f32) -> f32 {
    coseno(x - PI / 2.0)
}
