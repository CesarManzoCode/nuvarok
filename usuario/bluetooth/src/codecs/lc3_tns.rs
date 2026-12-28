//! TNS: predicción lineal sobre el espectro para moldear el ruido en el tiempo
//! (uno o dos filtros en celosía de orden hasta 8).

use super::lc3_bits::{Escritor, Lector};
use super::lc3_tablas as t;
use super::mat;

#[derive(Clone, Copy, Default)]
pub struct Tns {
    filtros: usize,
    /// Trama de pocos bytes: el predictor se suaviza y cambia su modelo.
    suavizado: bool,
    orden: [usize; 2],
    rc: [[i32; 8]; 2],
}

/// Límites de cuantización y valores de los coeficientes de reflexión, por
/// 32768.
const UMBRAL: [u16; 8] = [0x0bcf, 0x2307, 0x390e, 0x4d23, 0x5e98, 0x6cd4, 0x775b, 0x7dd2];
const VALOR: [u16; 9] = [0x0000, 0x1785, 0x2e3d, 0x4362, 0x563c, 0x6625, 0x7295, 0x7b1d, 0x7f74];
/// Ventana de autocorrelación.
const VENTANA: [f32; 9] = [
    1.0, 0.998028026, 0.992135406, 0.982391584, 0.968910791, 0.951849807, 0.931404933, 0.907808230, 0.881323137,
];
/// Rayas espectrales de cada ancho de banda a 10 ms.
pub const RAYAS: [usize; 5] = [80, 160, 240, 320, 400];
/// Donde empieza el primer filtro.
const INICIO: usize = 12;

fn filtros_de(ancho: usize) -> usize {
    if ancho >= 3 { 2 } else { 1 }
}

fn coeficientes(orden: usize, q: &[i32; 8]) -> [f32; 8] {
    core::array::from_fn(|i| {
        if i >= orden {
            return 0.0;
        }
        let m = f32::from(VALOR[(q[i].unsigned_abs() as usize).min(8)]) / 32768.0;
        if q[i] < 0 { -m } else { m }
    })
}

/// Predictor de cada filtro: `(ganancia, a)`.
fn prediccion(ancho: usize, filtro: usize, x: &[f32]) -> (f32, [f32; 9]) {
    const LIMITES: [&[usize]; 5] = [
        &[12, 34, 57, 80],
        &[12, 61, 110, 160],
        &[12, 88, 164, 240],
        &[12, 61, 110, 160, 213, 266, 320],
        &[12, 74, 137, 200, 266, 333, 400],
    ];
    let lim = LIMITES[ancho];
    let mut r = [0.0f32; 9];
    let mut nulo = false;
    for s in 0..3 {
        let base = 3 * filtro + s;
        let tramo = &x[lim[base]..lim[base + 1]];
        let auto = |k: usize| tramo.iter().zip(tramo.iter().skip(k)).map(|(a, b)| a * b).sum::<f32>();
        let e = auto(0);
        if e == 0.0 {
            nulo = true;
            continue;
        }
        for (k, v) in r.iter_mut().enumerate().skip(1) {
            *v += auto(k) / e;
        }
    }
    r[0] = 3.0;
    for k in 1..9 {
        r[k] = if nulo { 0.0 } else { r[k] * VENTANA[k] };
    }
    // Levinson-Durbin.
    let mut a = [0.0f32; 9];
    a[0] = 1.0;
    let mut error = r[0];
    for k in 1..9 {
        let mut n = -r[k];
        for i in 1..k {
            n -= a[i] * r[k - i];
        }
        let rc = n / error;
        error *= 1.0 - rc * rc;
        let previo = a;
        for i in 1..k {
            a[i] = previo[i] + rc * previo[k - i];
        }
        a[k] = rc;
    }
    (r[0] / error, a)
}

/// De un predictor a sus coeficientes de reflexión.
fn reflexion(a: &[f32; 9]) -> [f32; 8] {
    let mut rc = [0.0f32; 8];
    let mut a = *a;
    for m in (1..9).rev() {
        let k = a[m];
        rc[m - 1] = k;
        let e = (1.0 - k * k).max(1e-9);
        let previo = a;
        for i in 1..m {
            a[i] = (previo[i] - k * previo[m - i]) / e;
        }
    }
    rc
}

/// Decide los filtros y filtra el espectro.
pub fn analizar(ancho: usize, casi_nyquist: bool, bytes: usize, x: &mut [f32]) -> Tns {
    let mut tns = Tns { filtros: filtros_de(ancho), suavizado: bytes * 8 < 480, ..Tns::default() };
    let mut rc = [[0.0f32; 8]; 2];
    for f in 0..tns.filtros {
        let (ganancia, mut a) = prediccion(ancho, f, x);
        if casi_nyquist || ganancia <= 1.5 {
            continue;
        }
        if tns.suavizado && ganancia < 2.0 {
            let gamma = 1.0 - 0.15 * (2.0 - ganancia) / 0.5;
            let mut g = 1.0;
            for v in a.iter_mut().skip(1) {
                g *= gamma;
                *v *= g;
            }
        }
        let k = reflexion(&a);
        for i in 0..8 {
            let m = k[i].abs();
            let supera = |n: usize| m >= f32::from(UMBRAL[n]) / 32768.0;
            let mut q = if supera(4) { 4 } else { 0 };
            for _ in 0..4 {
                if !supera(q) {
                    break;
                }
                q += 1;
            }
            tns.rc[f][i] = if k[i] < 0.0 { -(q as i32) } else { q as i32 };
        }
        tns.orden[f] = tns.rc[f].iter().rposition(|&q| q != 0).map_or(0, |p| p + 1);
        rc[f] = coeficientes(tns.orden[f], &tns.rc[f]);
    }
    celosia(&tns, &rc, ancho, false, x);
    tns
}

fn celosia(tns: &Tns, rc: &[[f32; 8]; 2], ancho: usize, inversa: bool, x: &mut [f32]) {
    let tramo = RAYAS[ancho] / tns.filtros.max(1);
    let mut s = [0.0f32; 8];
    let mut desde = INICIO;
    for f in 0..tns.filtros {
        let hasta = tramo * (1 + f);
        let orden = tns.orden[f];
        if orden > 0 {
            for v in x.iter_mut().take(hasta).skip(desde) {
                let mut xi = *v;
                if inversa {
                    xi -= s[7] * rc[f][7];
                    for k in (0..7).rev() {
                        xi -= s[k] * rc[f][k];
                        s[k + 1] = s[k] + rc[f][k] * xi;
                    }
                    s[0] = xi;
                } else {
                    let mut s1 = xi;
                    for k in 0..orden {
                        let s0 = s[k];
                        s[k] = s1;
                        s1 = rc[f][k] * xi + s0;
                        xi += rc[f][k] * s0;
                    }
                }
                *v = xi;
            }
            if inversa {
                s[orden..].fill(0.0);
            }
        }
        desde = hasta;
    }
}

pub fn sintetizar(tns: &Tns, ancho: usize, x: &mut [f32]) {
    let rc: [[f32; 8]; 2] = core::array::from_fn(|f| coeficientes(tns.orden[f], &tns.rc[f]));
    celosia(tns, &rc, ancho, true, x);
}

/// Lo que ocupará en la trama.
pub fn bits(tns: &Tns) -> i32 {
    (0..tns.filtros)
        .map(|f| {
            let orden = tns.orden[f];
            let mut n = 2048u32;
            if orden > 0 {
                n += u32::from(t::BITS_ORDEN_TNS[usize::from(tns.suavizado)][orden - 1]);
            }
            for i in 0..orden {
                n += u32::from(t::BITS_COEF_TNS[i][(8 + tns.rc[f][i]).clamp(0, 16) as usize]);
            }
            n.div_ceil(2048) as i32
        })
        .sum()
}

pub fn escribir(tns: &Tns, e: &mut Escritor) {
    for f in 0..tns.filtros {
        let orden = tns.orden[f];
        e.bit(u32::from(orden > 0));
        if orden == 0 {
            continue;
        }
        e.simbolo(&t::MODELOS_ORDEN_TNS[usize::from(tns.suavizado)], orden - 1);
        for i in 0..orden {
            e.simbolo(&t::MODELOS_COEF_TNS[i], (8 + tns.rc[f][i]).clamp(0, 16) as usize);
        }
    }
}

pub fn leer(l: &mut Lector, ancho: usize, bytes: usize) -> Option<Tns> {
    let mut tns = Tns { filtros: filtros_de(ancho), suavizado: bytes * 8 < 480, ..Tns::default() };
    for f in 0..tns.filtros {
        if l.bit() == 0 {
            continue;
        }
        tns.orden[f] = 1 + l.simbolo(&t::MODELOS_ORDEN_TNS[usize::from(tns.suavizado)]);
        if tns.orden[f] > 8 {
            return None;
        }
        for i in 0..tns.orden[f] {
            tns.rc[f][i] = l.simbolo(&t::MODELOS_COEF_TNS[i]) as i32 - 8;
        }
    }
    Some(tns)
}

/// El nivel en dB de una energía, para la ganancia global.
pub fn db(e: f32) -> f32 {
    10.0 * mat::log10(e.max(1e-10))
}
