//! Trigonometría, logaritmos y potencias en enteros. Los ángulos van en
//! 65536 partes de vuelta y los valores en Q16 (65536 = 1).

use alloc::boxed::Box;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;

/// Una vuelta.
pub const VUELTA: i32 = 65536;

/// Seno de un cuarto de vuelta en 257 puntos, por la serie de Taylor.
const CUARTO: [i32; 257] = {
    let mut t = [0; 257];
    let mut i = 0;
    while i <= 256 {
        // π/2 en Q30.
        let x = 1_686_629_713i64 * i as i64 / 256;
        let x2 = (x * x) >> 30;
        let mut termino = x;
        let mut suma = x;
        let mut k = 1;
        while k <= 6 {
            termino = -((termino * x2) >> 30) / ((2 * k) * (2 * k + 1));
            suma += termino;
            k += 1;
        }
        t[i] = ((suma + (1 << 13)) >> 14) as i32;
        i += 1;
    }
    t
};

pub fn seno(a: i32) -> i32 {
    let a = a & 0xffff;
    let (cuadrante, mut resto) = (a >> 14, a & 0x3fff);
    if cuadrante & 1 != 0 {
        resto = 0x4000 - resto;
    }
    let (i, f) = ((resto >> 6) as usize, resto & 63);
    let v = if i >= 256 { CUARTO[256] } else { CUARTO[i] + ((CUARTO[i + 1] - CUARTO[i]) * f >> 6) };
    if cuadrante >= 2 { -v } else { v }
}

pub fn coseno(a: i32) -> i32 {
    seno(a.wrapping_add(VUELTA / 4))
}

/// De centésimas de grado a partes de vuelta.
pub fn de_grados(centesimas: i64) -> i32 {
    (centesimas.rem_euclid(36_000) * 65536 / 36_000) as i32
}

/// El ángulo (0 a 65535) del vector `(x, y)` desde el eje x hacia el eje y.
/// Se equivoca en menos de un cuarto de grado.
pub fn arcotangente(y: i32, x: i32) -> i32 {
    let (ax, ay) = (i64::from(x).abs(), i64::from(y).abs());
    if ax == 0 && ay == 0 {
        return 0;
    }
    let z = (ax.min(ay) << 16) / ax.max(ay);
    let mut a = (z >> 3) + (((z * (65536 - z)) >> 16) * 2848 >> 16);
    if ay > ax {
        a = 16384 - a;
    }
    if x < 0 {
        a = 32768 - a;
    }
    if y < 0 {
        a = 65536 - a;
    }
    (a & 0xffff) as i32
}

/// Logaritmo en base 2 (Q16) de `x` (Q16, mayor que 0).
pub fn log2(x: u32) -> i32 {
    let x = x.max(1);
    let alto = 31 - x.leading_zeros() as i32;
    // La mantisa en [1, 2) con 30 bits de fracción.
    let mut m = (u64::from(x) << 30) >> alto;
    let mut fraccion = 0;
    for bit in (0..16).rev() {
        m = (m * m) >> 30;
        if m >= 2 << 30 {
            m >>= 1;
            fraccion |= 1 << bit;
        }
    }
    (alto - 16) * 65536 + fraccion
}

/// 2^(1/2), 2^(1/4), … en Q30.
const RAICES: [u64; 16] = {
    let mut t = [0; 16];
    let mut v = 2u64 << 30;
    let mut i = 0;
    while i < 16 {
        v = (v << 30).isqrt();
        t[i] = v;
        i += 1;
    }
    t
};

/// 2 elevado a `x` (Q16); el resultado, en Q16 y sin pasar de `u32::MAX`.
pub fn exp2(x: i32) -> u32 {
    let (entero, fraccion) = (x >> 16, x & 0xffff);
    let mut m = 1u64 << 30;
    for (i, r) in RAICES.iter().enumerate() {
        if fraccion & (0x8000 >> i) != 0 {
            m = (m * r) >> 30;
        }
    }
    // De Q30 a Q16.
    let corre = 14 - entero;
    match corre {
        64.. => 0,
        0..64 => (m >> corre).min(u64::from(u32::MAX)) as u32,
        _ => (m << (-corre).min(32)).min(u64::from(u32::MAX)) as u32,
    }
}

/// `base` (Q16) elevada a `exponente` centésimas.
pub fn potencia(base: u32, exponente: u32) -> u32 {
    if base == 0 {
        return 0;
    }
    let l = i64::from(log2(base)) * i64::from(exponente) / 100;
    exp2(l.clamp(-(32 << 16), 15 << 16) as i32)
}

/// Partes en que se divide una curva guardada.
const PASOS: usize = 1024;
/// Exponentes distintos que se guardan.
const CURVAS: usize = 32;

/// `potencia` de 0 a 1 con un exponente, en una tabla.
pub struct Curva([u32; PASOS + 1]);

impl Curva {
    /// Las tablas se quedan: los exponentes que se usan son unos pocos. `None`
    /// si ya hay demasiados.
    pub fn de(exponente: u32) -> Option<&'static Curva> {
        static HECHAS: Mutex<Vec<(u32, &'static Curva)>> = Mutex::new(Vec::new());
        let mut hechas = HECHAS.tomar();
        if let Some(c) = hechas.iter().find(|c| c.0 == exponente) {
            return Some(c.1);
        }
        if hechas.len() >= CURVAS {
            return None;
        }
        let tabla = core::array::from_fn(|i| potencia((i * 65536 / PASOS) as u32, exponente).min(65536));
        let c: &'static Curva = Box::leak(Box::new(Curva(tabla)));
        hechas.push((exponente, c));
        Some(c)
    }

    /// `v` de 0 a 65536 (Q16).
    #[inline(always)]
    pub fn en(&self, v: u32) -> u32 {
        let v = v.min(65536);
        let (i, f) = ((v / 64) as usize, v % 64);
        let (a, b) = (self.0[i], self.0[(i + 1).min(PASOS)]);
        a + (b - a) * f / 64
    }
}
