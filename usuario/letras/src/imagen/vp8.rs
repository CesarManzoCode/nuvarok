//! WebP con pérdida: un único cuadro clave de VP8 (RFC 6386).

use alloc::string::String;
use alloc::vec::Vec;

use super::vp8_tablas::{CAMBIOS, CUANT_AC, CUANT_DC, PROBABILIDADES, SUBMODOS};
use super::{lienzo, medidas};

fn mal() -> String {
    String::from("WebP con pérdida dañado")
}

/// El descodificador aritmético.
struct Logico<'a> {
    d: &'a [u8],
    pos: usize,
    valor: u32,
    rango: u32,
    bits: u32,
}

impl<'a> Logico<'a> {
    fn nuevo(d: &'a [u8]) -> Self {
        let de = |i: usize| u32::from(d.get(i).copied().unwrap_or(0));
        Logico { d, pos: 2, valor: de(0) << 8 | de(1), rango: 255, bits: 0 }
    }

    fn si(&mut self, p: u8) -> bool {
        let corte = 1 + (((self.rango - 1) * u32::from(p)) >> 8);
        let grande = corte << 8;
        let r = self.valor >= grande;
        if r {
            self.rango -= corte;
            self.valor -= grande;
        } else {
            self.rango = corte;
        }
        while self.rango < 128 {
            self.valor <<= 1;
            self.rango <<= 1;
            self.bits += 1;
            if self.bits == 8 {
                self.bits = 0;
                self.valor |= u32::from(self.d.get(self.pos).copied().unwrap_or(0));
                self.pos += 1;
            }
        }
        r
    }

    fn numero(&mut self, n: u32) -> i32 {
        (0..n).fold(0, |v, _| v << 1 | i32::from(self.si(128)))
    }

    /// Un número con signo, si está.
    fn delta(&mut self, n: u32) -> i32 {
        if !self.si(128) {
            return 0;
        }
        let v = self.numero(n);
        if self.si(128) { -v } else { v }
    }
}

// Modos de 16×16 y de color.
const DC: u8 = 0;
const V: u8 = 1;
const H: u8 = 2;
const TM: u8 = 3;
const POR_BLOQUES: u8 = 4;

// Modos de 4×4, en el orden de las tablas.
const B_DC: u8 = 0;
const B_TM: u8 = 1;
const B_VE: u8 = 2;
const B_HE: u8 = 3;

fn submodo(l: &mut Logico<'_>, p: &[u8; 9]) -> u8 {
    if !l.si(p[0]) {
        B_DC
    } else if !l.si(p[1]) {
        B_TM
    } else if !l.si(p[2]) {
        B_VE
    } else if !l.si(p[3]) {
        if !l.si(p[4]) {
            B_HE
        } else if !l.si(p[5]) {
            5
        } else {
            6
        }
    } else if !l.si(p[6]) {
        4
    } else if !l.si(p[7]) {
        7
    } else if !l.si(p[8]) {
        8
    } else {
        9
    }
}

/// Un plano con borde: 127 arriba, 129 a la izquierda.
struct Plano {
    p: Vec<u8>,
    paso: usize,
}

impl Plano {
    fn nuevo(ancho: usize, alto: usize) -> Plano {
        let paso = ancho + 24;
        let mut p = alloc::vec![129u8; paso * (alto + 1)];
        p[..paso].fill(127);
        Plano { p, paso }
    }

    /// El lugar de (x, y), con x ≥ -1 e y ≥ -1.
    fn en(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.paso + x + 1
    }
}

fn corto(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Predice un bloque de `n` × `n` (16 o 8) en `o`.
fn predecir_bloque(pl: &mut Plano, o: usize, n: usize, modo: u8, hay_arriba: bool, hay_izq: bool) {
    let s = pl.paso;
    let p = &mut pl.p;
    match modo {
        DC => {
            let mut suma = 0u32;
            let mut cuantos = 0;
            if hay_arriba {
                suma += (0..n).map(|i| u32::from(p[o - s + i])).sum::<u32>();
                cuantos += n;
            }
            if hay_izq {
                suma += (0..n).map(|i| u32::from(p[o + i * s - 1])).sum::<u32>();
                cuantos += n;
            }
            let v = if cuantos == 0 { 128 } else { ((suma + cuantos as u32 / 2) / cuantos as u32) as u8 };
            for y in 0..n {
                p[o + y * s..o + y * s + n].fill(v);
            }
        }
        _ => {
            let esquina = i32::from(p[o - s - 1]);
            for y in 0..n {
                let izq = p[o + y * s - 1];
                for x in 0..n {
                    let arriba = p[o - s + x];
                    p[o + y * s + x] = match modo {
                        V => arriba,
                        H => izq,
                        _ => corto(i32::from(izq) + i32::from(arriba) - esquina),
                    };
                }
            }
        }
    }
}

/// Predice un bloque de 4×4; `a` son los 8 de arriba.
fn predecir_4(pl: &mut Plano, o: usize, modo: u8, a: [u8; 8]) {
    let s = pl.paso;
    let p = &mut pl.p;
    let x = u32::from(p[o - s - 1]);
    let l: [u32; 4] = core::array::from_fn(|i| u32::from(p[o + i * s - 1]));
    let a = a.map(u32::from);
    let m2 = |a: u32, b: u32| (a + b + 1) >> 1;
    let m3 = |a: u32, b: u32, c: u32| (a + 2 * b + c + 2) >> 2;
    let mut r = [[0u32; 4]; 4];
    match modo {
        B_DC => {
            let v = (a[..4].iter().sum::<u32>() + l.iter().sum::<u32>() + 4) >> 3;
            r = [[v; 4]; 4];
        }
        B_TM => {
            for (f, fila) in r.iter_mut().enumerate() {
                for (c, v) in fila.iter_mut().enumerate() {
                    *v = u32::from(corto(l[f] as i32 + a[c] as i32 - x as i32));
                }
            }
        }
        B_VE => {
            let fila = [m3(x, a[0], a[1]), m3(a[0], a[1], a[2]), m3(a[1], a[2], a[3]), m3(a[2], a[3], a[4])];
            r = [fila; 4];
        }
        B_HE => {
            r = [[m3(x, l[0], l[1]); 4], [m3(l[0], l[1], l[2]); 4], [m3(l[1], l[2], l[3]); 4], [m3(l[2], l[3], l[3]); 4]];
        }
        // Abajo a la izquierda.
        4 => {
            for (f, fila) in r.iter_mut().enumerate() {
                for (c, v) in fila.iter_mut().enumerate() {
                    let i = f + c;
                    *v = m3(a[i], a[i + 1], a[(i + 2).min(7)]);
                }
            }
        }
        // Abajo a la derecha, sobre el borde de l3 a a3.
        5 => {
            let e = [l[3], l[2], l[1], l[0], x, a[0], a[1], a[2], a[3]];
            for (f, fila) in r.iter_mut().enumerate() {
                for (c, v) in fila.iter_mut().enumerate() {
                    let i = 3 + c - f;
                    *v = m3(e[i], e[i + 1], e[i + 2]);
                }
            }
        }
        // Vertical a la derecha.
        6 => {
            let [i, j, k, _] = l;
            r[0] = [m2(x, a[0]), m2(a[0], a[1]), m2(a[1], a[2]), m2(a[2], a[3])];
            r[1] = [m3(i, x, a[0]), m3(x, a[0], a[1]), m3(a[0], a[1], a[2]), m3(a[1], a[2], a[3])];
            r[2] = [m3(j, i, x), r[0][0], r[0][1], r[0][2]];
            r[3] = [m3(k, j, i), r[1][0], r[1][1], r[1][2]];
        }
        // Vertical a la izquierda.
        7 => {
            r[0] = [m2(a[0], a[1]), m2(a[1], a[2]), m2(a[2], a[3]), m2(a[3], a[4])];
            r[1] = [m3(a[0], a[1], a[2]), m3(a[1], a[2], a[3]), m3(a[2], a[3], a[4]), m3(a[3], a[4], a[5])];
            r[2] = [r[0][1], r[0][2], r[0][3], m3(a[4], a[5], a[6])];
            r[3] = [r[1][1], r[1][2], r[1][3], m3(a[5], a[6], a[7])];
        }
        // Horizontal hacia abajo.
        8 => {
            let [i, j, k, ll] = l;
            r[0] = [m2(i, x), m3(i, x, a[0]), m3(x, a[0], a[1]), m3(a[0], a[1], a[2])];
            r[1] = [m2(j, i), m3(j, i, x), r[0][0], r[0][1]];
            r[2] = [m2(k, j), m3(k, j, i), r[1][0], r[1][1]];
            r[3] = [m2(ll, k), m3(ll, k, j), r[2][0], r[2][1]];
        }
        // Horizontal hacia arriba.
        _ => {
            let [i, j, k, ll] = l;
            r[0] = [m2(i, j), m3(i, j, k), m2(j, k), m3(j, k, ll)];
            r[1] = [r[0][2], r[0][3], m2(k, ll), m3(k, ll, ll)];
            r[2] = [r[1][2], r[1][3], ll, ll];
            r[3] = [ll; 4];
        }
    }
    for (f, fila) in r.iter().enumerate() {
        for (c, v) in fila.iter().enumerate() {
            p[o + f * s + c] = *v as u8;
        }
    }
}

/// La transformada inversa de un bloque, sumada a lo predicho.
fn sumar_transformada(pl: &mut Plano, o: usize, c: &[i32; 16]) {
    let por_cos = |v: i64| v + ((v * 20091) >> 16);
    let por_sen = |v: i64| (v * 35468) >> 16;
    let una = |e: [i64; 4]| {
        let (a, b) = (e[0] + e[2], e[0] - e[2]);
        let c = por_sen(e[1]) - por_cos(e[3]);
        let d = por_cos(e[1]) + por_sen(e[3]);
        [a + d, b + c, b - c, a - d]
    };
    let mut medio = [0i64; 16];
    for x in 0..4 {
        let r = una([c[x], c[4 + x], c[8 + x], c[12 + x]].map(i64::from));
        for y in 0..4 {
            medio[4 * y + x] = r[y];
        }
    }
    for y in 0..4 {
        let r = una([medio[4 * y], medio[4 * y + 1], medio[4 * y + 2], medio[4 * y + 3]]);
        let fila = o + y * pl.paso;
        for (p, v) in pl.p[fila..fila + 4].iter_mut().zip(r) {
            *p = (i64::from(*p) + ((v + 4) >> 3)).clamp(0, 255) as u8;
        }
    }
}

/// La transformada de Walsh de los términos continuos.
fn walsh(e: &[i32; 16]) -> [i32; 16] {
    let mut m = [0; 16];
    for x in 0..4 {
        let (a, b) = (e[x] + e[12 + x], e[4 + x] + e[8 + x]);
        let (c, d) = (e[4 + x] - e[8 + x], e[x] - e[12 + x]);
        (m[x], m[4 + x], m[8 + x], m[12 + x]) = (a + b, c + d, a - b, d - c);
    }
    let mut s = [0; 16];
    for y in 0..4 {
        let f = &m[4 * y..4 * y + 4];
        let (a, b, c, d) = (f[0] + f[3], f[1] + f[2], f[1] - f[2], f[0] - f[3]);
        for (x, v) in [a + b, c + d, a - b, d - c].into_iter().enumerate() {
            s[4 * y + x] = (v + 3) >> 3;
        }
    }
    s
}

type Probabilidades = [[[[u8; 11]; 3]; 8]; 4];

/// Los coeficientes de un bloque; devuelve si hubo alguno.
fn coeficientes(l: &mut Logico<'_>, prob: &Probabilidades, tipo: usize, ctx: usize, dq: [i32; 2], salida: &mut [i32; 16]) -> bool {
    const BANDAS: [usize; 16] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7];
    const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
    const EXTRAS: [&[u8]; 4] = [
        &[173, 148, 140],
        &[176, 155, 140, 135],
        &[180, 157, 141, 134, 130],
        &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129],
    ];
    let mut i = usize::from(tipo == 0);
    let mut p = &prob[tipo][BANDAS[i]][ctx.min(2)];
    if !l.si(p[0]) {
        return false;
    }
    while i < 16 {
        if !l.si(p[1]) {
            i += 1;
            if i < 16 {
                p = &prob[tipo][BANDAS[i]][0];
            }
            continue;
        }
        let v = if !l.si(p[2]) {
            1
        } else if !l.si(p[3]) {
            if !l.si(p[4]) { 2 } else { 3 + i32::from(l.si(p[5])) }
        } else if !l.si(p[6]) {
            if !l.si(p[7]) {
                5 + i32::from(l.si(159))
            } else {
                let alto = i32::from(l.si(165));
                7 + 2 * alto + i32::from(l.si(145))
            }
        } else {
            let b1 = usize::from(l.si(p[8]));
            let b0 = usize::from(l.si(p[9 + b1]));
            let cual = 2 * b1 + b0;
            3 + (8 << cual) + EXTRAS[cual].iter().fold(0, |v, &q| v << 1 | i32::from(l.si(q)))
        };
        let con_signo = if l.si(128) { -v } else { v };
        salida[ZIGZAG[i]] = (con_signo * dq[usize::from(i > 0)]).clamp(-32768, 32767);
        i += 1;
        if i == 16 {
            break;
        }
        p = &prob[tipo][BANDAS[i]][if v == 1 { 1 } else { 2 }];
        if !l.si(p[0]) {
            break;
        }
    }
    true
}

/// Cómo se filtra un macrobloque.
#[derive(Clone, Copy, Default)]
struct Filtro {
    nivel: i32,
    interior: i32,
    por_dentro: bool,
}

fn s8(v: i32) -> i32 {
    v.clamp(-128, 127)
}

/// Filtra `n` puntos de un borde: `o` es el primero de q, `a_traves` lo que hay
/// entre puntos a un lado y otro, `a_lo_largo` entre puntos del borde.
#[allow(clippy::too_many_arguments)]
fn borde(p: &mut [u8], o: usize, a_traves: usize, a_lo_largo: usize, n: usize, limite: i32, interior: i32, hev: i32, de_bloque: bool, simple: bool) {
    let d = a_traves;
    for k in 0..n {
        let q = o + k * a_lo_largo;
        let u = |p: &[u8], i: usize| i32::from(p[i]) - 128;
        let (p1, p0, q0, q1) = (u(p, q - 2 * d), u(p, q - d), u(p, q), u(p, q + d));
        if (p0 - q0).abs() * 2 + (p1 - q1).abs() / 2 > limite {
            continue;
        }
        let poner = |p: &mut [u8], i: usize, v: i32| p[i] = (s8(v) + 128) as u8;
        // El ajuste común de los dos puntos del borde.
        let ajustar = |p: &mut [u8], exteriores: bool| {
            let a = s8(if exteriores { s8(p1 - q1) } else { 0 } + 3 * (q0 - p0));
            let b = s8(a + 3) >> 3;
            let a = s8(a + 4) >> 3;
            poner(p, q, q0 - a);
            poner(p, q - d, p0 + b);
            a
        };
        if simple {
            ajustar(p, true);
            continue;
        }
        let (p3, p2, q2, q3) = (u(p, q - 4 * d), u(p, q - 3 * d), u(p, q + 2 * d), u(p, q + 3 * d));
        if [p3 - p2, p2 - p1, p1 - p0, q3 - q2, q2 - q1, q1 - q0].iter().any(|v| v.abs() > interior) {
            continue;
        }
        let variado = (p1 - p0).abs() > hev || (q1 - q0).abs() > hev;
        if de_bloque {
            let a = (ajustar(p, variado) + 1) >> 1;
            if !variado {
                poner(p, q + d, q1 - a);
                poner(p, q - 2 * d, p1 + a);
            }
        } else if variado {
            ajustar(p, true);
        } else {
            let w = s8(s8(p1 - q1) + 3 * (q0 - p0));
            for (i, peso) in [27, 18, 9].into_iter().enumerate() {
                let a = s8((peso * w + 63) >> 7);
                let (antes, despues) = ([p0, p1, p2][i], [q0, q1, q2][i]);
                poner(p, q + i * d, despues - a);
                poner(p, q - (i + 1) * d, antes + a);
            }
        }
    }
}

/// El contenido de un trozo `VP8 `.
pub(super) fn descodificar(datos: &[u8]) -> Result<(u32, u32, Vec<u32>), String> {
    if datos.len() < 10 || datos[0] & 1 != 0 || datos[3..6] != [0x9D, 0x01, 0x2A] {
        return Err(mal());
    }
    let primera = (u32::from_le_bytes([datos[0], datos[1], datos[2], 0]) >> 5) as usize;
    let ancho = u32::from(u16::from_le_bytes([datos[6], datos[7]]) & 0x3FFF);
    let alto = u32::from(u16::from_le_bytes([datos[8], datos[9]]) & 0x3FFF);
    let n = medidas(ancho, alto)?;
    let (w, h) = (ancho as usize, alto as usize);
    let (mbw, mbh) = (w.div_ceil(16), h.div_ceil(16));
    let resto = datos.get(10..).ok_or_else(mal)?;
    let mut l = Logico::nuevo(resto.get(..primera).ok_or_else(mal)?);

    l.numero(2);
    // Segmentos: (cuantizador, filtro) de cada uno.
    let mut seg_q = [0i32; 4];
    let mut seg_f = [0i32; 4];
    let mut seg_prob = [255u8; 3];
    let (mut con_seg, mut mapa_seg, mut absolutos) = (false, false, false);
    if l.si(128) {
        con_seg = true;
        mapa_seg = l.si(128);
        if l.si(128) {
            absolutos = l.si(128);
            seg_q = core::array::from_fn(|_| l.delta(7));
            seg_f = core::array::from_fn(|_| l.delta(6));
        }
        if mapa_seg {
            seg_prob = core::array::from_fn(|_| if l.si(128) { l.numero(8) as u8 } else { 255 });
        }
    }
    let simple = l.si(128);
    let nivel_base = l.numero(6);
    let agudeza = l.numero(3);
    let (mut delta_intra, mut delta_bloques) = (0, 0);
    let con_deltas = l.si(128);
    if con_deltas && l.si(128) {
        let referencias: [i32; 4] = core::array::from_fn(|_| l.delta(6));
        let modos: [i32; 4] = core::array::from_fn(|_| l.delta(6));
        (delta_intra, delta_bloques) = (referencias[0], modos[0]);
    }
    let partes = 1usize << l.numero(2);
    let qi = l.numero(7);
    let dq: [i32; 5] = core::array::from_fn(|_| l.delta(4));
    l.si(128);
    let mut prob: Probabilidades = PROBABILIDADES;
    for (p, c) in prob.iter_mut().flatten().flatten().flatten().zip(CAMBIOS.iter().flatten().flatten().flatten()) {
        if l.si(*c) {
            *p = l.numero(8) as u8;
        }
    }
    let prob_salto = l.si(128).then(|| l.numero(8) as u8);

    // Las particiones de los coeficientes.
    let tras = resto.get(primera..).ok_or_else(mal)?;
    let mut desde = 3 * (partes - 1);
    let mut lectores = Vec::with_capacity(partes);
    for k in 0..partes {
        let largo = if k + 1 < partes {
            let b = tras.get(3 * k..3 * k + 3).ok_or_else(mal)?;
            u32::from_le_bytes([b[0], b[1], b[2], 0]) as usize
        } else {
            tras.len().saturating_sub(desde)
        };
        let fin = desde.saturating_add(largo).min(tras.len());
        lectores.push(Logico::nuevo(tras.get(desde.min(fin)..fin).unwrap_or(&[])));
        desde = fin;
    }

    // Los factores de cada segmento: (luma, segundo orden, color).
    let factores: [[[i32; 2]; 3]; 4] = core::array::from_fn(|s| {
        let q = if !con_seg { qi } else if absolutos { seg_q[s] } else { qi + seg_q[s] };
        let de = |t: &[u16; 128], d: i32| i32::from(t[(q.clamp(0, 127) + d).clamp(0, 127) as usize]);
        [
            [de(&CUANT_DC, dq[0]), de(&CUANT_AC, 0)],
            [de(&CUANT_DC, dq[1]) * 2, (de(&CUANT_AC, dq[2]) * 155 / 100).max(8)],
            [de(&CUANT_DC, dq[3]).min(132), de(&CUANT_AC, dq[4])],
        ]
    });

    let mut y = Plano::nuevo(mbw * 16, mbh * 16);
    let mut uv = [Plano::nuevo(mbw * 8, mbh * 8), Plano::nuevo(mbw * 8, mbh * 8)];
    let mut filtros = alloc::vec![Filtro::default(); mbw * mbh];
    // Los contextos: modos de 4×4 y si hubo coeficientes (4 de luma, 2 + 2 de color, 1).
    let mut modos_arriba = alloc::vec![[B_DC; 4]; mbw];
    let mut hubo_arriba = alloc::vec![[0u8; 9]; mbw];

    for my in 0..mbh {
        let mut modos_izq = [B_DC; 4];
        let mut hubo_izq = [0u8; 9];
        for mx in 0..mbw {
            let seg = if mapa_seg {
                if !l.si(seg_prob[0]) { usize::from(l.si(seg_prob[1])) } else { 2 + usize::from(l.si(seg_prob[2])) }
            } else {
                0
            };
            let salto = prob_salto.is_some_and(|p| l.si(p));
            let modo = if !l.si(145) {
                POR_BLOQUES
            } else if !l.si(156) {
                if !l.si(163) { DC } else { V }
            } else if !l.si(128) {
                H
            } else {
                TM
            };
            let mut sub = [B_DC; 16];
            if modo == POR_BLOQUES {
                for k in 0..16 {
                    let (f, c) = (k / 4, k % 4);
                    let arriba = if f == 0 { modos_arriba[mx][c] } else { sub[k - 4] };
                    let izq = if c == 0 { modos_izq[f] } else { sub[k - 1] };
                    sub[k] = submodo(&mut l, &SUBMODOS[usize::from(arriba)][usize::from(izq)]);
                }
            } else {
                sub = [match modo {
                    V => B_VE,
                    H => B_HE,
                    TM => B_TM,
                    _ => B_DC,
                }; 16];
            }
            modos_arriba[mx] = [sub[12], sub[13], sub[14], sub[15]];
            modos_izq = [sub[3], sub[7], sub[11], sub[15]];
            let modo_color = if !l.si(142) {
                DC
            } else if !l.si(114) {
                V
            } else if !l.si(183) {
                H
            } else {
                TM
            };

            // Los coeficientes.
            let [fy, f2, fc] = factores[seg];
            let mut coef = [[0i32; 16]; 24];
            let mut alguno = false;
            let arriba = &mut hubo_arriba[mx];
            if salto {
                arriba[..8].fill(0);
                hubo_izq[..8].fill(0);
                if modo != POR_BLOQUES {
                    arriba[8] = 0;
                    hubo_izq[8] = 0;
                }
            } else {
                let parte = &mut lectores[my % partes];
                let mut tipo = 3;
                if modo != POR_BLOQUES {
                    let mut segundo = [0; 16];
                    let hay = coeficientes(parte, &prob, 1, usize::from(arriba[8] + hubo_izq[8]), f2, &mut segundo);
                    arriba[8] = u8::from(hay);
                    hubo_izq[8] = u8::from(hay);
                    alguno |= hay;
                    for (k, v) in walsh(&segundo).into_iter().enumerate() {
                        coef[k][0] = v;
                    }
                    tipo = 0;
                }
                for (k, bloque) in coef.iter_mut().enumerate() {
                    let (tipo, dqs, a, i) = if k < 16 {
                        (tipo, fy, k % 4, k / 4)
                    } else {
                        let j = k - 16;
                        (2, fc, 4 + 2 * (j / 4) + j % 2, 4 + 2 * (j / 4) + (j % 4) / 2)
                    };
                    let hay = coeficientes(parte, &prob, tipo, usize::from(arriba[a] + hubo_izq[i]), dqs, bloque);
                    arriba[a] = u8::from(hay);
                    hubo_izq[i] = u8::from(hay);
                    alguno |= hay;
                }
            }

            // Predecir y sumar.
            let o = y.en(mx * 16, my * 16);
            if modo == POR_BLOQUES {
                // Los cuatro de arriba a la derecha del macrobloque.
                let esquina: [u8; 4] = core::array::from_fn(|i| {
                    if my == 0 {
                        127
                    } else if mx + 1 < mbw {
                        y.p[o - y.paso + 16 + i]
                    } else {
                        y.p[o - y.paso + 15]
                    }
                });
                for k in 0..16 {
                    let (f, c) = (k / 4, k % 4);
                    let ob = o + f * 4 * y.paso + c * 4;
                    let a: [u8; 8] = core::array::from_fn(|i| {
                        if i >= 4 && c == 3 { esquina[i - 4] } else { y.p[ob - y.paso + i] }
                    });
                    predecir_4(&mut y, ob, sub[k], a);
                    sumar_transformada(&mut y, ob, &coef[k]);
                }
            } else {
                predecir_bloque(&mut y, o, 16, modo, my > 0, mx > 0);
                for k in 0..16 {
                    let ob = o + (k / 4) * 4 * y.paso + (k % 4) * 4;
                    sumar_transformada(&mut y, ob, &coef[k]);
                }
            }
            for (j, plano) in uv.iter_mut().enumerate() {
                let o = plano.en(mx * 8, my * 8);
                predecir_bloque(plano, o, 8, modo_color, my > 0, mx > 0);
                for k in 0..4 {
                    let ob = o + (k / 2) * 4 * plano.paso + (k % 2) * 4;
                    sumar_transformada(plano, ob, &coef[16 + 4 * j + k]);
                }
            }

            // Lo que toca al filtro.
            let mut nivel = if !con_seg { nivel_base } else if absolutos { seg_f[seg] } else { nivel_base + seg_f[seg] };
            nivel = nivel.clamp(0, 63);
            if con_deltas {
                nivel += delta_intra + if modo == POR_BLOQUES { delta_bloques } else { 0 };
                nivel = nivel.clamp(0, 63);
            }
            let mut interior = nivel;
            if agudeza > 0 {
                interior >>= if agudeza > 4 { 2 } else { 1 };
                interior = interior.min(9 - agudeza);
            }
            filtros[my * mbw + mx] = Filtro { nivel, interior: interior.max(1), por_dentro: alguno || modo == POR_BLOQUES };
        }
    }

    // El filtro de bordes, con todo ya reconstruido.
    for (k, f) in filtros.iter().enumerate() {
        if f.nivel == 0 {
            continue;
        }
        let (mx, my) = (k % mbw, k / mbw);
        let hev = i32::from(f.nivel >= 15) + i32::from(f.nivel >= 40);
        let de_mb = (f.nivel + 2) * 2 + f.interior;
        let de_bloque = f.nivel * 2 + f.interior;
        // Primero los bordes verticales, luego los horizontales.
        for horizontal in [false, true] {
            let hay_mb = if horizontal { my > 0 } else { mx > 0 };
            let mut filtrar = |plano: &mut Plano, lado: usize| {
                let o = plano.en(mx * lado, my * lado);
                let (a_traves, a_lo_largo) = if horizontal { (plano.paso, 1) } else { (1, plano.paso) };
                if hay_mb {
                    borde(&mut plano.p, o, a_traves, a_lo_largo, lado, de_mb, f.interior, hev, false, simple);
                }
                if f.por_dentro {
                    for e in (4..lado).step_by(4) {
                        borde(&mut plano.p, o + e * a_traves, a_traves, a_lo_largo, lado, de_bloque, f.interior, hev, true, simple);
                    }
                }
            };
            filtrar(&mut y, 16);
            if !simple {
                for plano in &mut uv {
                    filtrar(plano, 8);
                }
            }
        }
    }

    // A RGB, con el color interpolado entre sus muestras.
    let mut salida = lienzo(n)?;
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    for py in 0..h {
        let cy = py / 2;
        let vy = if py & 1 != 0 { (cy + 1).min(ch - 1) } else { cy.saturating_sub(1) };
        for px in 0..w {
            let cx = px / 2;
            let vx = if px & 1 != 0 { (cx + 1).min(cw - 1) } else { cx.saturating_sub(1) };
            let [u, v] = [0, 1].map(|j| {
                let p = &uv[j];
                let de = |x, y| i32::from(p.p[p.en(x, y)]);
                (9 * de(cx, cy) + 3 * de(vx, cy) + 3 * de(cx, vy) + de(vx, vy) + 8) >> 4
            });
            let por = |v: i32, c: i32| (v * c) >> 8;
            let luz = por(i32::from(y.p[y.en(px, py)]), 19077);
            let c = |v: i32| u32::from(corto(v >> 6));
            let r = c(luz + por(v, 26149) - 14234);
            let g = c(luz - por(u, 6419) - por(v, 13320) + 8708);
            let b = c(luz + por(u, 33050) - 17685);
            salida[py * w + px] = 0xFF00_0000 | r << 16 | g << 8 | b;
        }
    }
    Ok((ancho, alto, salida))
}
