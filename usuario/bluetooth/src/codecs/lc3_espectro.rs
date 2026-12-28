//! El espectro cuantizado: la ganancia global, el ajuste al presupuesto de
//! bits, la codificación aritmética por pares, el residuo y el relleno de
//! ruido. `x` son las `ne` rayas que se codifican.

use super::lc3_bits::{Escritor, Lector};
use super::lc3_tablas as t;
use super::lc3_tns::db;
use super::mat;

/// Lo que viaja en la trama.
#[derive(Clone, Copy, Default)]
pub struct Lado {
    /// Rayas que se mandan.
    pub nq: usize,
    pub lsb: bool,
    pub g_idx: i32,
}

/// Lo que el codificador arrastra de una trama a la siguiente.
#[derive(Clone, Copy, Default)]
pub struct Reserva {
    desvio: f32,
    sobrante: f32,
}

/// Por debajo de esto, una raya cuantizada es cero.
const CERO: f32 = 10.0 / 16.0;
const REDONDEO: f32 = 6.0 / 16.0;

fn desplazamiento_ganancia(sr: usize, bytes: usize) -> i32 {
    let extra = (bytes * 8) / (10 * (1 + sr));
    (105 + 5 * (1 + sr) + extra.min(115)).min(255) as i32
}

fn ganancia(g: i32) -> f32 {
    mat::exp2(g as f32 * (core::f32::consts::LOG2_10 / 28.0))
}

/// `(alta tasa, con bit menos significativo aparte)`.
fn modos(sr: usize, bytes: usize) -> (bool, bool) {
    (bytes > 20 * (1 + sr), bytes >= 20 * (3 + sr))
}

fn bits_nq(ne: usize) -> u32 {
    4 + [32, 64, 128, 256, 512].into_iter().filter(|&n| ne > n).count() as u32
}

/// Los bits fijos del espectro: cuántas rayas, el modo y lo que el
/// codificador aritmético se guarda.
pub fn bits_propios(ne: usize, bytes: usize) -> i32 {
    bits_nq(ne) as i32 + 3 + (bytes.saturating_sub(1) / 160).min(2) as i32
}

/// La ganancia que deja el espectro dentro del presupuesto, por bisección.
fn estimar(x: &[f32], presupuesto: f32, g_off: i32) -> (i32, i32, bool) {
    let n4 = x.len() / 4;
    let mut x2_max = 0.0f32;
    let energias: alloc::vec::Vec<f32> = x
        .chunks_exact(4)
        .map(|c| {
            c.iter()
                .map(|v| {
                    x2_max = x2_max.max(v * v);
                    v * v
                })
                .sum::<f32>()
        })
        .map(db)
        .collect();
    let bits = (presupuesto + 0.5) as i32;
    let mut g = 255 - g_off;
    let mut tope = n4;
    let mut paso = 128;
    while paso > 0 {
        let suelo = (g - paso) as f32 * (20.0 / 28.0);
        let mut j = tope;
        while j > 0 && energias[j - 1] < suelo {
            j -= 1;
        }
        let ultimo = j;
        let costo: f32 = energias[..j]
            .iter()
            .map(|e| {
                let d = e - suelo;
                if d < 0.0 {
                    2.7
                } else if d < 43.0 {
                    d + 7.0
                } else {
                    2.0 * d - 36.0
                }
            })
            .sum();
        if costo > bits as f32 * 1.4 {
            tope = ultimo;
        } else {
            g -= paso;
        }
        paso /= 2;
    }
    let x_max = mat::raiz(x2_max);
    let mut minima = 255 - g_off;
    let mut paso = 128;
    while paso > 0 {
        if 32767.0 * ganancia(minima - paso) > x_max {
            minima -= paso;
        }
        paso /= 2;
    }
    let reinicia = g < minima || x_max == 0.0;
    (if reinicia { minima } else { g }, minima, reinicia)
}

fn ajuste(sr: usize, g_idx: i32, bits: i32, presupuesto: i32, g_min: i32) -> i32 {
    let limites = [[80, 500, 850], [230, 1025, 1700], [380, 1550, 2550], [530, 2075, 3400], [680, 2600, 4250]][sr];
    let [a, b, c] = limites;
    let (mut delta, mut den) = (0, 48);
    if bits < a {
        delta = 3 * (bits + 48);
    } else if bits < b {
        let n0 = 3 * (a + 48);
        delta = n0 * (b - a) + (bits - a) * (b - n0);
        den *= b - a;
    } else {
        delta += bits.min(c);
    }
    let delta = (delta + den / 2) / den;
    if bits < presupuesto - (delta + 2) {
        -i32::from(g_idx > g_min)
    } else if bits > presupuesto {
        i32::from(g_idx < 255) + i32::from(g_idx < 254 && bits >= presupuesto + delta)
    } else {
        0
    }
}

/// Divide por la ganancia; devuelve las rayas hasta el último par que no es
/// cero.
fn cuantizar(g: i32, x: &mut [f32]) -> usize {
    let inversa = ganancia(-g);
    for v in x.iter_mut() {
        *v *= inversa;
    }
    x.chunks_exact(2).rposition(|p| p[0].abs() >= CERO || p[1].abs() >= CERO).map_or(0, |i| 2 * (i + 1))
}

fn estado_siguiente(estado: u8, a: u32, b: u32, k: usize) -> u8 {
    let n = if k > 1 { 12 + k as u32 } else { 1 + (a + b) * (k as u32 + 1) };
    ((u32::from(estado) << 4) + n) as u8
}

/// Los bits que cuesta, con `presupuesto` 0 sin límite. Devuelve `(bits, rayas,
/// lsb aparte)`.
fn contar(sr: usize, bytes: usize, ne: usize, x: &[f32], nq: usize, presupuesto: i32) -> (i32, usize, bool) {
    let (alta, lsb) = modos(sr, bytes);
    let limite = if presupuesto > 0 { presupuesto * 2048 } else { i32::MAX };
    let (mut bits, mut bits_lsb, mut fin, mut n_fin) = (0i32, 0i32, 0i32, 0usize);
    let mut estado = 0u8;
    let mut i = 0;
    for mitad in 0..2 {
        let tabla = &t::BUSQUEDA_ESPECTRO[usize::from(alta)][mitad];
        while i < nq.min((ne + 2) >> (1 - mitad)) && bits <= limite {
            let mut a = (x[i].abs() + REDONDEO) as u32;
            let mut b = (x[i + 1].abs() + REDONDEO) as u32;
            let lut = &tabla[usize::from(estado)];
            let s = i32::from(a != 0) + i32::from(b != 0);
            bits += s * 2048;
            let mut m = (a | b) >> 2;
            let mut k = 0usize;
            let coste = |modelo: u8, simbolo: u32| i32::from(t::BITS_ESPECTRO[usize::from(modelo)][simbolo.min(16) as usize]);
            if m != 0 {
                if lsb {
                    bits += coste(lut[k], 16) - 2 * 2048;
                    k += 1;
                    bits_lsb += 2 + i32::from(a == 1) + i32::from(b == 1);
                    m >>= 1;
                }
                while m != 0 {
                    bits += coste(lut[k.min(3)], 16);
                    m >>= 1;
                    k += 1;
                }
                bits += k as i32 * 2 * 2048;
                a >>= k;
                b >>= k;
                k = k.min(3);
            }
            bits += coste(lut[k], a + 4 * b);
            if s != 0 && bits <= limite {
                n_fin = i + 2;
                fin = bits;
            }
            estado = estado_siguiente(estado, a, b, k);
            i += 2;
        }
    }
    let aparte = lsb && fin.saturating_add(bits_lsb * 2048) > limite;
    if presupuesto == 0 {
        fin += bits_lsb * 2048;
    }
    ((fin + 2047) / 2048, n_fin, aparte)
}

/// Cuantiza `x` para que quepa en `presupuesto` bits.
pub fn analizar(sr: usize, bytes: usize, presupuesto: i32, reserva: &mut Reserva, x: &mut [f32]) -> Lado {
    let ne = x.len();
    let acotado = (reserva.desvio + reserva.sobrante).clamp(-40.0, 40.0);
    let desvio = 0.8 * reserva.desvio + 0.2 * acotado;
    let g_off = desplazamiento_ganancia(sr, bytes);
    let (g, g_min, reinicia) = estimar(x, presupuesto as f32 + desvio, g_off);
    let nq = cuantizar(g, x);
    let (bits, _, _) = contar(sr, bytes, ne, x, nq, 0);
    reserva.desvio = if reinicia { 0.0 } else { desvio };
    reserva.sobrante = if reinicia { 0.0 } else { (presupuesto - bits) as f32 };
    let extra = ajuste(sr, g_off + g, bits, presupuesto, g_off + g_min);
    let nq = if extra != 0 { cuantizar(extra, x) } else { nq };
    let (_, nq, lsb) = contar(sr, bytes, ne, x, nq, presupuesto);
    Lado { nq, lsb, g_idx: g + extra + g_off }
}

pub fn escribir_lado(l: &Lado, ne: usize, e: &mut Escritor) {
    e.bits(((l.nq >> 1).max(1) - 1) as u32, bits_nq(ne));
    e.bit(u32::from(l.lsb));
    e.bits(l.g_idx.clamp(0, 255) as u32, 8);
}

pub fn leer_lado(l: &mut Lector, ne: usize) -> Option<Lado> {
    let nq = (l.bits(bits_nq(ne)) as usize + 1) * 2;
    let lsb = l.bit() != 0;
    let g_idx = l.bits(8) as i32;
    (nq <= ne).then_some(Lado { nq, lsb, g_idx })
}

/// Cuánto ruido hay donde el espectro quedó a cero (0 a 7).
fn nivel_de_ruido(tope: usize, x: &[f32], nq: usize) -> u32 {
    let (mut suma, mut n, mut z) = (0.0f32, 0u32, 0);
    let mut i = 21;
    while i < tope + 3 {
        let cero = i >= nq.min(tope) || x[i].abs() < CERO;
        z = if cero { z + 1 } else { 0 };
        if z > 6 {
            suma += x.get(i - 3).map_or(0.0, |v| v.abs());
            n += 1;
        }
        i += 1;
    }
    if n == 0 {
        return 7;
    }
    (8 - (16.0 * suma / n as f32 + 0.5) as i32).clamp(0, 7) as u32
}

fn rellenar(tope: usize, nf: u32, mut semilla: u32, g: f32, x: &mut [f32], nq: usize) {
    let s = g * (8 - nf) as f32 / 16.0;
    let mut z = 0;
    let mut i = 21;
    while i < tope + 3 {
        let cero = i >= nq.min(tope) || x[i] == 0.0;
        z = if cero { z + 1 } else { 0 };
        if z > 6 {
            semilla = (13849 + semilla * 31821) & 0xffff;
            if let Some(v) = x.get_mut(i - 3) {
                *v = if semilla & 0x8000 != 0 { -s } else { s };
            }
        }
        i += 1;
    }
}

/// Ruido, pares, y con lo que sobre, el residuo o los bits menos
/// significativos.
pub fn escribir(sr: usize, bytes: usize, tope: usize, lado: &Lado, x: &[f32], e: &mut Escritor) {
    let ne = x.len();
    let (alta, _) = modos(sr, bytes);
    e.bits(nivel_de_ruido(tope, x, lado.nq), 3);
    let mut estado = 0u8;
    let mut i = 0;
    for mitad in 0..2 {
        let tabla = &t::BUSQUEDA_ESPECTRO[usize::from(alta)][mitad];
        while i < lado.nq.min((ne + 2) >> (1 - mitad)) {
            let mut a = (x[i].abs() + REDONDEO) as u32;
            let mut b = (x[i + 1].abs() + REDONDEO) as u32;
            let lut = &tabla[usize::from(estado)];
            let mut m = (a | b) >> 2;
            let (mut k, mut resto) = (0usize, 0usize);
            if m != 0 {
                if lado.lsb {
                    e.simbolo(&t::MODELOS_ESPECTRO[usize::from(lut[k])], 16);
                    k += 1;
                    m >>= 1;
                }
                while m != 0 {
                    e.bit(a >> k);
                    e.bit(b >> k);
                    e.simbolo(&t::MODELOS_ESPECTRO[usize::from(lut[k.min(3)])], 16);
                    m >>= 1;
                    k += 1;
                }
                let lsb = usize::from(lado.lsb);
                a >>= lsb;
                b >>= lsb;
                resto = k - lsb;
                k = k.min(3);
            }
            if a != 0 {
                e.bit(u32::from(x[i] < 0.0));
            }
            if b != 0 {
                e.bit(u32::from(x[i + 1] < 0.0));
            }
            a >>= resto;
            b >>= resto;
            e.simbolo(&t::MODELOS_ESPECTRO[usize::from(lut[k])], (a + 4 * b) as usize);
            estado = estado_siguiente(estado, a, b, k);
            i += 2;
        }
    }
    let mut quedan = e.quedan().max(0);
    if lado.lsb {
        for i in (0..lado.nq).step_by(2) {
            if quedan <= 0 {
                break;
            }
            let a = (x[i].abs() + REDONDEO) as u32;
            let b = (x[i + 1].abs() + REDONDEO) as u32;
            if (a | b) >> 2 == 0 {
                continue;
            }
            for (v, y) in [(a, x[i]), (b, x[i + 1])] {
                if quedan > 0 {
                    e.bit(v);
                }
                quedan -= 1;
                if v == 1 {
                    if quedan > 0 {
                        e.bit(u32::from(y < 0.0));
                    }
                    quedan -= 1;
                }
            }
        }
    } else {
        for &v in &x[..lado.nq] {
            if quedan <= 0 {
                break;
            }
            let m = v.abs();
            if m < CERO {
                continue;
            }
            let b = (m - (mat::piso(m) as f32) < CERO) != (v < 0.0);
            e.bit(u32::from(b));
            quedan -= 1;
        }
    }
}

/// Lee el espectro en `x` (ya a su escala y con el ruido). `false` si la trama
/// no se entiende.
pub fn leer(sr: usize, bytes: usize, tope: usize, lado: &Lado, l: &mut Lector, x: &mut [f32]) -> bool {
    let ne = x.len();
    let (alta, _) = modos(sr, bytes);
    x.fill(0.0);
    let nf = l.bits(3);
    let mut semilla = 0u32;
    let mut estado = 0u8;
    let mut i = 0;
    for mitad in 0..2 {
        let tabla = &t::BUSQUEDA_ESPECTRO[usize::from(alta)][mitad];
        while i < lado.nq.min((ne + 2) >> (1 - mitad)) {
            let lut = &tabla[usize::from(estado)];
            let (mut u, mut v, mut k, mut shl) = (0u32, 0u32, 0usize, 0u32);
            let mut s = l.simbolo(&t::MODELOS_ESPECTRO[usize::from(lut[0])]);
            if lado.lsb && s >= 16 {
                k = 1;
                s = l.simbolo(&t::MODELOS_ESPECTRO[usize::from(lut[1])]);
                shl = 1;
            }
            while s >= 16 && shl < 14 {
                u |= l.bit() << shl;
                v |= l.bit() << shl;
                k = (k + 1).min(3);
                s = l.simbolo(&t::MODELOS_ESPECTRO[usize::from(lut[k])]);
                shl += 1;
            }
            if s >= 16 {
                return false;
            }
            let (a, b) = (s as u32 % 4, s as u32 / 4);
            u |= a << shl;
            v |= b << shl;
            x[i] = if u != 0 && l.bit() != 0 { -(u as f32) } else { u as f32 };
            x[i + 1] = if v != 0 && l.bit() != 0 { -(v as f32) } else { v as f32 };
            semilla = semilla.wrapping_add((u & 0x7fff) * i as u32 + (v & 0x7fff) * (i as u32 + 1)) & 0xffff;
            estado = estado_siguiente(estado, a, b, k);
            i += 2;
        }
    }
    let mut quedan = l.quedan().max(0);
    if lado.lsb {
        for i in (0..lado.nq).step_by(2) {
            if quedan <= 0 {
                break;
            }
            if x[i].abs().max(x[i + 1].abs()) < 4.0 {
                continue;
            }
            for j in [i, i + 1] {
                let habia = x[j];
                let uno = quedan > 0 && l.bit() != 0;
                quedan -= 1;
                if !uno {
                    continue;
                }
                if habia != 0.0 {
                    x[j] += if habia < 0.0 { -1.0 } else { 1.0 };
                } else {
                    if quedan <= 0 {
                        quedan -= 1;
                        continue;
                    }
                    quedan -= 1;
                    x[j] = if l.bit() != 0 { -1.0 } else { 1.0 };
                }
                semilla = (semilla + j as u32) & 0xffff;
            }
        }
    } else {
        for v in x[..lado.nq].iter_mut() {
            if quedan <= 0 {
                break;
            }
            if *v == 0.0 {
                continue;
            }
            if l.bit() == 0 {
                *v -= if *v < 0.0 { 5.0 / 16.0 } else { 3.0 / 16.0 };
            } else {
                *v += if *v > 0.0 { 5.0 / 16.0 } else { 3.0 / 16.0 };
            }
            quedan -= 1;
        }
    }
    let g = ganancia(lado.g_idx - desplazamiento_ganancia(sr, bytes));
    let vacia = lado.nq <= 2 && x[0] == 0.0 && x[1] == 0.0 && lado.g_idx <= 0 && nf >= 7;
    for v in &mut x[..lado.nq] {
        *v *= g;
    }
    if !vacia {
        rellenar(tope, nf, semilla, g, x, lado.nq);
    }
    true
}
