//! Las pocas funciones reales que hacen falta, sin biblioteca matemática.

use crate::interprete::{arco_tangente, seno};

pub fn raiz(v: f64) -> f64 {
    if !(v > 0.0) {
        return 0.0;
    }
    // Arranque a partir del exponente, y Newton.
    let mut r = f64::from_bits((v.to_bits() >> 1) + (1023u64 << 51));
    for _ in 0..5 {
        r = 0.5 * (r + v / r);
    }
    r
}

/// Logaritmo natural de un positivo.
fn logaritmo(v: f64) -> f64 {
    let bits = v.to_bits();
    let exponente = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let m = f64::from_bits(bits & 0x000f_ffff_ffff_ffff | 0x3ff0_0000_0000_0000);
    // ln m = 2·atanh((m − 1)/(m + 1)).
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let serie = t * (2.0 + t2 * (2.0 / 3.0 + t2 * (2.0 / 5.0 + t2 * (2.0 / 7.0 + t2 * (2.0 / 9.0 + t2 * 2.0 / 11.0)))));
    exponente as f64 * core::f64::consts::LN_2 + serie
}

fn exponencial(v: f64) -> f64 {
    let v = v.clamp(-700.0, 700.0);
    let k = (v / core::f64::consts::LN_2) as i64;
    let r = v - k as f64 * core::f64::consts::LN_2;
    let (mut termino, mut suma) = (1.0, 1.0);
    for n in 1..14 {
        termino *= r / f64::from(n);
        suma += termino;
    }
    suma * f64::from_bits(((k + 1023).clamp(1, 2046) as u64) << 52)
}

/// `base` (positiva) elevada a `exponente`.
pub fn potencia(base: f64, exponente: f64) -> f64 {
    exponencial(exponente * logaritmo(base))
}

/// La inclinación hacia +x y +y, en centésimas de grado, de un vector cuyas
/// componentes sobre la superficie son `x` e `y` (seno del ángulo con la
/// vertical; y hacia abajo).
pub fn de_componentes(x: f64, y: f64) -> (i16, i16) {
    let z = raiz(1.0 - (x * x + y * y).min(1.0));
    let angulo = |d: f64| {
        let (lado, signo) = if d < 0.0 { (-d, -1.0) } else { (d, 1.0) };
        let g = if lado <= z {
            arco_tangente(if z > 0.0 { lado / z } else { 0.0 })
        } else {
            90.0 - arco_tangente(z / lado)
        };
        (signo * g * 100.0).clamp(-9000.0, 9000.0) as i16
    };
    (angulo(x), angulo(y))
}

/// La de un lápiz que da su ángulo con la vertical y su acimut (antihorario
/// desde +x), en centésimas de grado.
pub fn inclinacion(altitud: u16, acimut: u16) -> (i16, i16) {
    let (a, z) = (f64::from(altitud.min(9000)) / 100.0, f64::from(acimut % 36000) / 100.0);
    if a <= 0.0 {
        return (0, 0);
    }
    de_componentes(seno(a) * seno(z + 90.0), -seno(a) * seno(z))
}
