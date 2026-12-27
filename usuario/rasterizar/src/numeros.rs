//! Las funciones de coma flotante que `core` no trae: piso, techo, raíz,
//! trigonometría, logaritmo y potencia.

use core::f64::consts::{FRAC_PI_2, LN_2, PI};

pub fn absoluto(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & !(1 << 63))
}

pub fn piso(x: f64) -> f64 {
    // Fuera de 2^52 ya no hay parte decimal.
    if !(absoluto(x) < 4_503_599_627_370_496.0) {
        return x;
    }
    let t = x as i64 as f64;
    if t > x { t - 1.0 } else { t }
}

pub fn techo(x: f64) -> f64 {
    -piso(-x)
}

pub fn redondear(x: f64) -> f64 {
    piso(x + 0.5)
}

pub fn truncar(x: f64) -> f64 {
    if x < 0.0 { techo(x) } else { piso(x) }
}

pub fn raiz(x: f64) -> f64 {
    if !(x > 0.0) || x == f64::INFINITY {
        return if x == f64::INFINITY { x } else { 0.0 };
    }
    // Partida por el exponente y Newton.
    let mut r = f64::from_bits((x.to_bits() >> 1) + (1023u64 << 51));
    for _ in 0..6 {
        r = 0.5 * (r + x / r);
    }
    r
}

/// Seno por la serie, tras reducir a [-π/2, π/2].
pub fn seno(x: f64) -> f64 {
    if !x.is_finite() {
        return 0.0;
    }
    let mut a = x - 2.0 * PI * piso((x + PI) / (2.0 * PI));
    if a > FRAC_PI_2 {
        a = PI - a;
    } else if a < -FRAC_PI_2 {
        a = -PI - a;
    }
    let a2 = a * a;
    let mut termino = a;
    let mut suma = a;
    for k in 1..10 {
        termino *= -a2 / f64::from((2 * k) * (2 * k + 1));
        suma += termino;
    }
    suma
}

pub fn coseno(x: f64) -> f64 {
    seno(x + FRAC_PI_2)
}

fn arcotangente_chica(x: f64) -> f64 {
    // Con |x| ≤ tan(π/12) la serie converge deprisa.
    let x2 = x * x;
    let mut potencia = x;
    let mut suma = x;
    for k in 1..14 {
        potencia *= -x2;
        suma += potencia / f64::from(2 * k + 1);
    }
    suma
}

pub fn arcotangente(x: f64) -> f64 {
    if x < 0.0 {
        return -arcotangente(-x);
    }
    if x > 1.0 {
        return FRAC_PI_2 - arcotangente(1.0 / x);
    }
    const RAIZ3: f64 = 1.732_050_807_568_877_2;
    if x > 0.267_949 {
        PI / 6.0 + arcotangente_chica((x * RAIZ3 - 1.0) / (RAIZ3 + x))
    } else {
        arcotangente_chica(x)
    }
}

/// El ángulo de (x, y), en radianes, de -π a π.
pub fn arcotangente2(y: f64, x: f64) -> f64 {
    if x > 0.0 {
        arcotangente(y / x)
    } else if x < 0.0 {
        if y >= 0.0 { arcotangente(y / x) + PI } else { arcotangente(y / x) - PI }
    } else if y > 0.0 {
        FRAC_PI_2
    } else if y < 0.0 {
        -FRAC_PI_2
    } else {
        0.0
    }
}

/// Logaritmo natural; de lo que no es positivo da un número muy negativo.
pub fn logaritmo(x: f64) -> f64 {
    if !(x > 0.0) {
        return -1.0e308;
    }
    if x == f64::INFINITY {
        return x;
    }
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64 - 1023;
    let mut m = f64::from_bits(bits & 0x000F_FFFF_FFFF_FFFF | 0x3FF0_0000_0000_0000);
    if m > core::f64::consts::SQRT_2 {
        m /= 2.0;
        e += 1;
    }
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let mut potencia = z;
    let mut suma = z;
    for k in 1..14 {
        potencia *= z2;
        suma += potencia / f64::from(2 * k + 1);
    }
    2.0 * suma + e as f64 * LN_2
}

pub fn exponencial(x: f64) -> f64 {
    if x > 709.0 {
        return 1.0e308;
    }
    if !(x > -708.0) {
        return 0.0;
    }
    let k = redondear(x / LN_2);
    let r = x - k * LN_2;
    let mut termino = 1.0;
    let mut suma = 1.0;
    for i in 1..16 {
        termino *= r / f64::from(i);
        suma += termino;
    }
    suma * f64::from_bits(((k as i64 + 1023).clamp(1, 2046) as u64) << 52)
}

/// `base` elevada a `e`.
pub fn potencia(base: f64, e: f64) -> f64 {
    if e == 0.0 {
        return 1.0;
    }
    if base == 0.0 {
        return 0.0;
    }
    if base < 0.0 {
        // Solo exponentes enteros.
        if piso(e) != e {
            return 0.0;
        }
        let r = exponencial(e * logaritmo(-base));
        return if (e as i64) & 1 != 0 { -r } else { r };
    }
    exponencial(e * logaritmo(base))
}

/// Un número de [0, 1] a un byte.
pub fn a_byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}
