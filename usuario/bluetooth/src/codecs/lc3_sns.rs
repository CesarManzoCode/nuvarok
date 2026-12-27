//! SNS: el moldeado del ruido por 16 factores de escala, cuantizados en dos
//! etapas (libros de 32 vectores y un PVQ del residuo tras una DCT).

use super::lc3_bits::{Escritor, Lector};
use super::lc3_tablas as t;
use super::mat;

/// Lo que viaja en la trama: 38 bits.
#[derive(Clone, Copy, Default)]
pub struct Sns {
    bajo: usize,
    alto: usize,
    forma: usize,
    ganancia: usize,
    idx_a: u32,
    signo_a: bool,
    idx_b: u32,
    signo_b: bool,
}

/// Los índices posibles de cada parte (10 pulsos en 10 y 8 en 16).
const TAM_CORTO: u32 = 2_390_004;
const TAM_LARGO: u32 = 15_158_272;

/// DCT-II ortonormal de 16 puntos (`inversa`: la transpuesta).
fn dct16(x: &[f32; 16], inversa: bool) -> [f32; 16] {
    let mut m = [[0.0f32; 16]; 16];
    for (n, fila) in m.iter_mut().enumerate() {
        for (k, v) in fila.iter_mut().enumerate() {
            let c = if k == 0 { 0.25 } else { mat::raiz(0.125) };
            *v = c * mat::coseno(mat::PI * ((2 * n + 1) * k) as f32 / 32.0);
        }
    }
    core::array::from_fn(|i| (0..16).map(|j| x[j] * if inversa { m[i][j] } else { m[j][i] }).sum())
}

/// Los factores de escala de las energías por banda (64 bandas a 10 ms).
fn factores(sr: usize, energias: &[f32; 64]) -> [f32; 16] {
    let pre = [&t::PREENFASIS_18, &t::PREENFASIS_22, &t::PREENFASIS_26, &t::PREENFASIS_30][sr - 1];
    let mut e: [f32; 64] = core::array::from_fn(|i| {
        let (a, b) = (energias[i.saturating_sub(1)], energias[(i + 1).min(63)]);
        (a * 0.25 + energias[i] * 0.5 + b * 0.25) * pre[i]
    });
    let piso = (e.iter().sum::<f32>() * (1e-4 / 64.0)).max(1.0 / 4_294_967_296.0);
    for v in &mut e {
        *v = mat::log2(v.max(piso)) * 0.5;
    }
    let mut s: [f32; 16] = core::array::from_fn(|i| match i {
        0 => (e[0] + e[4]) / 12.0 + (e[0] + e[3]) * 2.0 / 12.0 + (e[1] + e[2]) * 3.0 / 12.0,
        15 => (e[59] + e[63]) / 12.0 + (e[60] + e[63]) * 2.0 / 12.0 + (e[61] + e[62]) * 3.0 / 12.0,
        _ => {
            let j = 4 * i;
            (e[j - 1] + e[j + 4]) / 12.0 + (e[j] + e[j + 3]) * 2.0 / 12.0 + (e[j + 1] + e[j + 2]) * 3.0 / 12.0
        }
    });
    let media = s.iter().sum::<f32>() / 16.0;
    for v in &mut s {
        *v = 0.85 * (*v - media);
    }
    s
}

fn mas_cercano(libro: &[[f32; 8]; 32], v: &[f32]) -> usize {
    let distancia = |c: &[f32; 8]| c.iter().zip(v).map(|(a, b)| (b - a) * (b - a)).sum::<f32>();
    let mut mejor = (0, distancia(&libro[0]));
    for (i, c) in libro.iter().enumerate().skip(1) {
        let d = distancia(c);
        if d < mejor.1 {
            mejor = (i, d);
        }
    }
    mejor.0
}

/// Pone pulsos de uno en uno donde más sube la correlación normalizada.
fn pulsos(x: &[f32], y: &mut [i32], cuantos: i32, corr: &mut f32, energia: &mut f32) {
    for _ in 0..cuantos {
        let medida = |i: usize, y: &[i32], corr: f32, energia: f32| {
            ((corr + x[i]) * (corr + x[i]), energia + 2.0 * y[i] as f32 + 1.0)
        };
        let mut mejor = 0;
        let (mut c2, mut e) = medida(0, y, *corr, *energia);
        for i in 1..x.len() {
            let (c, f) = medida(i, y, *corr, *energia);
            if c * e > f * c2 {
                (c2, e, mejor) = (c, f, i);
            }
        }
        *corr += x[mejor];
        *energia += 2.0 * y[mejor] as f32 + 1.0;
        y[mejor] += 1;
    }
}

fn normalizar(c: &[i32; 16]) -> [f32; 16] {
    let suma: i32 = c.iter().map(|v| v * v).sum();
    let n = if suma > 0 { 1.0 / mat::raiz(suma as f32) } else { 0.0 };
    core::array::from_fn(|i| c[i] as f32 * n)
}

/// MPVQ: el índice y el signo del primer pulso de un vector de pulsos.
fn enumerar(c: &[i32]) -> (u32, bool) {
    let n = c.len();
    let mut atras = (0..n).rev();
    let mut i = 0;
    let mut ci = 0;
    for p in atras.by_ref() {
        ci = c[p];
        if ci != 0 || i >= 15 {
            break;
        }
        i += 1;
    }
    let mut indice = 0u32;
    let mut signo = ci < 0;
    let mut j = ci.unsigned_abs() as usize;
    for p in atras {
        i += 1;
        let v = c[p];
        if v != 0 {
            indice = (indice << 1) | u32::from(signo);
            signo = v < 0;
        }
        indice = indice.wrapping_add(t::MPVQ[i.min(15)][j.min(10)] as u32);
        j += v.unsigned_abs() as usize;
    }
    (indice, signo)
}

fn desenumerar(mut indice: u32, mut signo: bool, mut pulsos: usize, c: &mut [i32]) {
    let n = c.len();
    let mut pos = 0;
    while pos < n && indice > 0 {
        let fila = &t::MPVQ[n - 1 - pos];
        let mut v = 0;
        while v < pulsos && indice < fila[(pulsos - v).min(10)] as u32 {
            v += 1;
        }
        indice = indice.saturating_sub(fila[(pulsos - v).min(10)] as u32);
        c[pos] = if signo { -(v as i32) } else { v as i32 };
        pulsos -= v;
        if v > 0 {
            signo = indice & 1 != 0;
            indice >>= 1;
        }
        pos += 1;
    }
    if pos < n {
        c[pos] = if signo { -(pulsos as i32) } else { pulsos as i32 };
        c[pos + 1..].fill(0);
    }
}

fn reconstruir(sns: &Sns, forma: &[f32; 16]) -> [f32; 16] {
    let g = t::GANANCIAS_SNS[sns.forma].get(sns.ganancia).copied().unwrap_or(0.0);
    let r = dct16(forma, true);
    core::array::from_fn(|i| {
        let base = if i < 8 { t::LIBRO_BAJO[sns.bajo][i] } else { t::LIBRO_ALTO[sns.alto][i - 8] };
        base + g * r[i]
    })
}

/// Los factores de las energías, ya cuantizados: lo que se manda y los que
/// verá el otro.
pub fn analizar(sr: usize, energias: &[f32; 64]) -> (Sns, [f32; 16]) {
    let s = factores(sr, energias);
    let mut sns =
        Sns { bajo: mas_cercano(&t::LIBRO_BAJO, &s[..8]), alto: mas_cercano(&t::LIBRO_ALTO, &s[8..]), ..Sns::default() };
    let r: [f32; 16] = core::array::from_fn(|i| {
        s[i] - if i < 8 { t::LIBRO_BAJO[sns.bajo][i] } else { t::LIBRO_ALTO[sns.alto][i - 8] }
    });
    let x = dct16(&r, false);
    let abs: [f32; 16] = core::array::from_fn(|i| x[i].abs());
    // Cuatro formas, cada una a partir de la anterior.
    let mut c = [[0i32; 16]; 4];
    let proyeccion = 5.0 / abs.iter().sum::<f32>().max(1e-31);
    let (mut corr, mut energia, mut puestos) = (0.0, 0.0, 0);
    for i in 0..16 {
        let v = mat::piso(abs[i] * proyeccion);
        c[3][i] = v;
        puestos += v;
        corr += v as f32 * abs[i];
        energia += (v * v) as f32;
    }
    pulsos(&abs, &mut c[3], 6 - puestos, &mut corr, &mut energia);
    c[2] = c[3];
    pulsos(&abs, &mut c[2], 2, &mut corr, &mut energia);
    c[1] = c[2];
    let mut puestos = 8;
    for i in 10..16 {
        c[1][i] = 0;
        puestos -= c[2][i];
        corr -= c[2][i] as f32 * abs[i];
        energia -= (c[2][i] * c[2][i]) as f32;
    }
    pulsos(&abs[..10], &mut c[1][..10], 10 - puestos, &mut corr, &mut energia);
    c[0] = c[1];
    pulsos(&abs[10..], &mut c[0][10..], 1, &mut corr, &mut energia);
    for forma in &mut c {
        for (v, &orig) in forma.iter_mut().zip(&x) {
            if orig < 0.0 {
                *v = -*v;
            }
        }
    }
    let mut mejor = f32::MAX;
    for (f, forma) in c.iter().enumerate() {
        let n = normalizar(forma);
        for (ig, &g) in t::GANANCIAS_SNS[f].iter().enumerate() {
            let error: f32 = x.iter().zip(&n).map(|(a, b)| (a - g * b) * (a - g * b)).sum();
            if error < mejor {
                (mejor, sns.forma, sns.ganancia) = (error, f, ig);
            }
        }
    }
    let elegido = c[sns.forma];
    (sns.idx_a, sns.signo_a) = enumerar(&elegido[..if sns.forma < 2 { 10 } else { 16 }]);
    if sns.forma == 0 {
        (sns.idx_b, sns.signo_b) = enumerar(&elegido[10..]);
    }
    let q = reconstruir(&sns, &normalizar(&elegido));
    (sns, q)
}

/// Los factores que dice la trama.
pub fn sintetizar(sns: &Sns) -> [f32; 16] {
    let mut c = [0i32; 16];
    let pulsos_a = [10, 10, 8, 6][sns.forma];
    let n = if sns.forma < 2 { 10 } else { 16 };
    desenumerar(sns.idx_a, sns.signo_a, pulsos_a, &mut c[..n]);
    match sns.forma {
        0 => desenumerar(sns.idx_b, sns.signo_b, 1, &mut c[10..]),
        1 => c[10..].fill(0),
        _ => {}
    }
    reconstruir(sns, &normalizar(&c))
}

/// Aplica los factores (interpolados a las 64 bandas) al espectro. Al
/// analizar, `inverso` es falso; al sintetizar, verdadero.
pub fn moldear(q: &[f32; 16], inverso: bool, bandas: &[u16; 65], x: &mut [f32]) {
    let v = |i: usize| if inverso { -q[i] } else { q[i] };
    let mut s = [0.0f32; 64];
    let (mut s0, mut s1) = (v(0), v(0));
    s[0] = s1;
    s[1] = s1;
    for i in 0..15 {
        s0 = s1;
        s1 = v(i + 1);
        for (k, peso) in [0.125, 0.375, 0.625, 0.875].into_iter().enumerate() {
            s[4 * i + 2 + k] = s0 + peso * (s1 - s0);
        }
    }
    s[62] = s1 + 0.125 * (s1 - s0);
    s[63] = s1 + 0.375 * (s1 - s0);
    for (b, &factor) in s.iter().enumerate() {
        let g = mat::exp2(-factor);
        let (a, z) = (usize::from(bandas[b]), usize::from(bandas[b + 1]));
        for v in x.iter_mut().take(z).skip(a) {
            *v *= g;
        }
    }
}

pub fn escribir(sns: &Sns, e: &mut Escritor) {
    e.bits(sns.bajo as u32, 5);
    e.bits(sns.alto as u32, 5);
    let largo = sns.forma >> 1;
    e.bit(largo as u32);
    let sub = sns.forma & 1;
    let ganancia = sns.ganancia as u32;
    if largo == 0 {
        let alto = if sub == 0 { 2 * (sns.idx_b + 1) + u32::from(sns.signo_b) } else { ganancia & 1 };
        e.bits(ganancia >> sub, 1);
        e.bit(u32::from(sns.signo_a));
        e.bits(alto * TAM_CORTO + sns.idx_a, 25);
    } else {
        let mezcla = if sub == 0 { sns.idx_a } else { TAM_LARGO + 2 * sns.idx_a + (ganancia & 1) };
        e.bits(ganancia >> sub, 2);
        e.bit(u32::from(sns.signo_a));
        e.bits(mezcla, 24);
    }
}

pub fn leer(l: &mut Lector) -> Option<Sns> {
    let mut s = Sns { bajo: l.bits(5) as usize, alto: l.bits(5) as usize, ..Sns::default() };
    let largo = l.bit();
    let mut ganancia = l.bits(1 + largo);
    s.signo_a = l.bit() != 0;
    let mut mezcla = l.bits(25 - largo);
    if largo == 0 {
        if mezcla >= TAM_CORTO * 14 {
            return None;
        }
        s.idx_a = mezcla % TAM_CORTO;
        mezcla /= TAM_CORTO;
        s.forma = usize::from(mezcla < 2);
        if s.forma == 0 {
            s.idx_b = (mezcla - 2) / 2;
            s.signo_b = !mezcla.is_multiple_of(2);
        } else {
            ganancia = (ganancia << 1) + mezcla % 2;
        }
    } else {
        if mezcla >= TAM_LARGO + 1_549_824 {
            return None;
        }
        s.forma = 2 + usize::from(mezcla >= TAM_LARGO);
        if s.forma == 2 {
            s.idx_a = mezcla;
        } else {
            mezcla -= TAM_LARGO;
            s.idx_a = mezcla / 2;
            ganancia = (ganancia << 1) + mezcla % 2;
        }
    }
    s.ganancia = ganancia as usize;
    Some(s)
}
