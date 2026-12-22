//! Compresión al escribir: zlib (RFC 1950/1951), LZO1X con el empaquetado en
//! segmentos de Btrfs y zstd (RFC 8878), escritos a partir de las
//! especificaciones públicas (ver I-034).
//!
//! Los tres comparten el mismo buscador de coincidencias (LZ77 con cadenas de
//! hash) y una lectura codiciosa del texto; cambia solo cómo se escribe cada
//! literal y cada coincidencia:
//! - zlib: un bloque deflate con los códigos de Huffman fijos;
//! - LZO1X: las instrucciones M2, M3 y M4 con los literales en los dos bits
//!   bajos de la instrucción anterior o en una corrida propia;
//! - zstd: un marco de un segmento, literales crudos y secuencias con las
//!   tablas FSE predefinidas.
//!
//! Quien escribe comprueba cada resultado descomprimiéndolo con los
//! descompresores propios antes de usarlo (`Volumen::comprimir_extension`).

use alloc::vec;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Buscador de coincidencias
// ---------------------------------------------------------------------------

const BITS_HASH: u32 = 15;
/// Cuántos candidatos se miran por posición.
const CADENA_MAXIMA: usize = 48;
/// Largo mínimo de una coincidencia.
const MINIMO: usize = 3;

/// Un pedazo del texto: `literales` bytes tal cual (desde `inicio`) y después,
/// si `largo > 0`, `largo` bytes copiados desde `distancia` bytes atrás.
#[derive(Clone, Copy, Debug)]
struct Pieza {
    inicio: usize,
    literales: usize,
    largo: usize,
    distancia: usize,
}

fn hash3(d: &[u8], i: usize) -> usize {
    let v = (d[i] as u32) | ((d[i + 1] as u32) << 8) | ((d[i + 2] as u32) << 16);
    (v.wrapping_mul(2_654_435_761) >> (32 - BITS_HASH)) as usize
}

/// Lee el texto de forma codiciosa (con una posición de espera, como hacen
/// los compresores comunes) y lo parte en piezas.
fn analizar(d: &[u8], ventana: usize, max_largo: usize) -> Vec<Pieza> {
    let n = d.len();
    let mut cabeza = vec![usize::MAX; 1 << BITS_HASH];
    let mut previo = vec![usize::MAX; n];
    let mut piezas = Vec::new();
    let insertar = |cabeza: &mut Vec<usize>, previo: &mut Vec<usize>, i: usize| {
        if i + MINIMO <= n {
            let h = hash3(d, i);
            previo[i] = cabeza[h];
            cabeza[h] = i;
        }
    };
    let buscar = |cabeza: &Vec<usize>, previo: &Vec<usize>, i: usize| -> (usize, usize) {
        if i + MINIMO > n {
            return (0, 0);
        }
        let tope = (n - i).min(max_largo);
        let mut mejor = (0usize, 0usize);
        let mut c = cabeza[hash3(d, i)];
        let mut vueltas = 0;
        while c != usize::MAX && vueltas < CADENA_MAXIMA {
            vueltas += 1;
            let dist = i - c;
            if dist > ventana {
                break;
            }
            if d[c + mejor.0.min(tope - 1)] == d[i + mejor.0.min(tope - 1)] {
                let mut l = 0;
                while l < tope && d[c + l] == d[i + l] {
                    l += 1;
                }
                if l > mejor.0 {
                    mejor = (l, dist);
                    if l == tope {
                        break;
                    }
                }
            }
            c = previo[c];
        }
        if mejor.0 >= MINIMO { mejor } else { (0, 0) }
    };
    let mut lit_inicio = 0usize;
    let mut i = 0usize;
    while i < n {
        let (l, dist) = buscar(&cabeza, &previo, i);
        if l == 0 {
            insertar(&mut cabeza, &mut previo, i);
            i += 1;
            continue;
        }
        // Espera de una posición: si la siguiente da una coincidencia más
        // larga, esta posición queda como literal.
        insertar(&mut cabeza, &mut previo, i);
        if i + 1 < n {
            let (l2, _) = buscar(&cabeza, &previo, i + 1);
            if l2 > l + 1 {
                i += 1;
                continue;
            }
        }
        piezas.push(Pieza { inicio: lit_inicio, literales: i - lit_inicio, largo: l, distancia: dist });
        for k in i + 1..i + l {
            insertar(&mut cabeza, &mut previo, k);
        }
        i += l;
        lit_inicio = i;
    }
    if lit_inicio < n || piezas.is_empty() {
        piezas.push(Pieza { inicio: lit_inicio, literales: n - lit_inicio, largo: 0, distancia: 0 });
    }
    piezas
}

// ---------------------------------------------------------------------------
// zlib
// ---------------------------------------------------------------------------

/// Escritor de bits del primero al último, el bit bajo primero (deflate y
/// zstd).
struct Bits {
    salida: Vec<u8>,
    acumulado: u64,
    cuenta: u32,
}

impl Bits {
    fn nuevo() -> Bits {
        Bits { salida: Vec::new(), acumulado: 0, cuenta: 0 }
    }

    fn poner(&mut self, valor: u64, n: u32) {
        if n == 0 {
            return;
        }
        let v = if n >= 64 { valor } else { valor & ((1u64 << n) - 1) };
        self.acumulado |= v << self.cuenta;
        self.cuenta += n;
        while self.cuenta >= 8 {
            self.salida.push(self.acumulado as u8);
            self.acumulado >>= 8;
            self.cuenta -= 8;
        }
    }

    fn terminar(mut self) -> Vec<u8> {
        if self.cuenta > 0 {
            self.salida.push(self.acumulado as u8);
        }
        self.salida
    }
}

const BASE_LARGO: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const EXTRA_LARGO: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const BASE_DIST: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const EXTRA_DIST: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

fn invertir(codigo: u32, n: u32) -> u32 {
    let mut r = 0;
    for i in 0..n {
        if codigo & (1 << i) != 0 {
            r |= 1 << (n - 1 - i);
        }
    }
    r
}

/// Un símbolo de literal/largo con el código de Huffman fijo.
fn simbolo_fijo(b: &mut Bits, s: u32) {
    let (codigo, n) = match s {
        0..=143 => (0x30 + s, 8),
        144..=255 => (0x190 + s - 144, 9),
        256..=279 => (s - 256, 7),
        _ => (0xC0 + s - 280, 8),
    };
    b.poner(invertir(codigo, n) as u64, n);
}

fn adler32(datos: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for trozo in datos.chunks(5552) {
        for &x in trozo {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// Un flujo zlib completo (cabecera, un bloque deflate con códigos fijos y
/// la suma Adler-32).
pub fn zlib(d: &[u8]) -> Vec<u8> {
    let mut b = Bits::nuevo();
    // CMF = 0x78 (deflate, ventana de 32 KiB), FLG = 0x9C (múltiplo de 31).
    b.poner(0x78, 8);
    b.poner(0x9C, 8);
    b.poner(1, 1); // último bloque
    b.poner(1, 2); // códigos fijos
    for p in analizar(d, 32768, 258) {
        for &x in &d[p.inicio..p.inicio + p.literales] {
            simbolo_fijo(&mut b, x as u32);
        }
        if p.largo > 0 {
            let li = BASE_LARGO.iter().rposition(|&v| v as usize <= p.largo).unwrap_or(0);
            simbolo_fijo(&mut b, 257 + li as u32);
            b.poner((p.largo - BASE_LARGO[li] as usize) as u64, EXTRA_LARGO[li] as u32);
            let di = BASE_DIST.iter().rposition(|&v| v as usize <= p.distancia).unwrap_or(0);
            b.poner(invertir(di as u32, 5) as u64, 5);
            b.poner((p.distancia - BASE_DIST[di] as usize) as u64, EXTRA_DIST[di] as u32);
        }
    }
    simbolo_fijo(&mut b, 256);
    let mut v = b.terminar();
    v.extend_from_slice(&adler32(d).to_be_bytes());
    v
}

// ---------------------------------------------------------------------------
// LZO1X
// ---------------------------------------------------------------------------

/// Largo extendido de LZO: tantos ceros como 255 quepan y el resto en un
/// byte distinto de cero.
fn largo_extendido(v: &mut Vec<u8>, mut resto: usize) {
    while resto > 255 {
        v.push(0);
        resto -= 255;
    }
    v.push(resto as u8);
}

/// Un flujo LZO1X de `d`.
pub fn lzo1x(d: &[u8]) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::with_capacity(d.len() + d.len() / 16 + 64);
    // Dónde están los dos bits de literales de la última coincidencia.
    let mut bits_estado: Option<usize> = None;
    let piezas = analizar(d, 49151, 2048);
    let emitir_literales = |v: &mut Vec<u8>, bits_estado: &mut Option<usize>, lits: &[u8]| {
        let n = lits.len();
        if n == 0 {
            return;
        }
        match *bits_estado {
            None => {
                // Comienzo del flujo.
                if n <= 238 {
                    v.push((17 + n) as u8);
                } else {
                    v.push(0);
                    largo_extendido(v, n - 3 - 15);
                }
            }
            Some(p) if n <= 3 => {
                v[p] |= n as u8;
            }
            Some(_) => {
                if n - 3 <= 15 {
                    v.push((n - 3) as u8);
                } else {
                    v.push(0);
                    largo_extendido(v, n - 3 - 15);
                }
            }
        }
        v.extend_from_slice(lits);
    };
    for p in &piezas {
        emitir_literales(&mut v, &mut bits_estado, &d[p.inicio..p.inicio + p.literales]);
        if p.largo == 0 {
            continue;
        }
        let (l, dist) = (p.largo, p.distancia);
        if dist <= 2048 && l <= 8 {
            let dd = dist - 1;
            let t = if l <= 4 { 64 | ((l - 3) << 5) | ((dd & 7) << 2) } else { 128 | ((l - 5) << 5) | ((dd & 7) << 2) };
            bits_estado = Some(v.len());
            v.push(t as u8);
            v.push((dd >> 3) as u8);
        } else if dist <= 16384 {
            if l - 2 <= 31 {
                v.push((32 | (l - 2)) as u8);
            } else {
                v.push(32);
                largo_extendido(&mut v, l - 2 - 31);
            }
            let dd = (dist - 1) << 2;
            bits_estado = Some(v.len());
            v.push(dd as u8);
            v.push((dd >> 8) as u8);
        } else {
            let dd = dist - 16384;
            let alto = ((dd & 0x4000) >> 11) as usize;
            if l - 2 <= 7 {
                v.push((16 | alto | (l - 2)) as u8);
            } else {
                v.push((16 | alto) as u8);
                largo_extendido(&mut v, l - 2 - 7);
            }
            let bajo = (dd & 0x3FFF) << 2;
            bits_estado = Some(v.len());
            v.push(bajo as u8);
            v.push((bajo >> 8) as u8);
        }
    }
    // Fin del flujo: M4 con distancia 16384.
    v.extend_from_slice(&[0x11, 0, 0]);
    v
}

/// Una extensión LZO de Btrfs: largo total, y por cada sector de entrada un
/// segmento con su largo y su flujo LZO1X; la cabecera de un segmento no
/// cruza el final de un sector de salida.
pub fn lzo(d: &[u8], sector: usize) -> Vec<u8> {
    let mut v = vec![0u8; 4];
    for trozo in d.chunks(sector) {
        let resto = sector - v.len() % sector;
        if resto < 4 {
            v.resize(v.len() + resto, 0);
        }
        let seg = lzo1x(trozo);
        v.extend_from_slice(&(seg.len() as u32).to_le_bytes());
        v.extend_from_slice(&seg);
    }
    let total = v.len() as u32;
    v[..4].copy_from_slice(&total.to_le_bytes());
    v
}

// ---------------------------------------------------------------------------
// zstd
// ---------------------------------------------------------------------------

const LL_BASE: [u32; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64, 128, 256, 512, 1024,
    2048, 4096, 8192, 16384, 32768, 65536,
];
const LL_BITS: [u8; 36] =
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ML_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33,
    34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387, 32771, 65539,
];
const ML_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2,
    3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
const LL_PREDEF: [i16; 36] =
    [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const ML_PREDEF: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];
const OF_PREDEF: [i16; 29] =
    [1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1];

/// La tabla para codificar con FSE una distribución normalizada.
struct TablaFse {
    log: u32,
    /// Estado siguiente, ordenado por símbolo (valores en `[T, 2T)`).
    estados: Vec<u16>,
    /// Por símbolo: `(delta de bits, delta para hallar el estado)`.
    simbolos: Vec<(i64, i64)>,
}

impl TablaFse {
    fn nueva(norm: &[i16], log: u32) -> TablaFse {
        let tamano = 1usize << log;
        let mascara = tamano - 1;
        let paso = (tamano >> 1) + (tamano >> 3) + 3;
        let mut alto = tamano - 1;
        let mut simbolo_en = vec![0u16; tamano];
        let mut acumulado = vec![0usize; norm.len() + 1];
        for (s, &c) in norm.iter().enumerate() {
            if c == -1 {
                acumulado[s + 1] = acumulado[s] + 1;
                simbolo_en[alto] = s as u16;
                alto = alto.wrapping_sub(1);
            } else {
                acumulado[s + 1] = acumulado[s] + c.max(0) as usize;
            }
        }
        let mut pos = 0usize;
        for (s, &c) in norm.iter().enumerate() {
            for _ in 0..c.max(0) {
                simbolo_en[pos] = s as u16;
                pos = (pos + paso) & mascara;
                while pos > alto {
                    pos = (pos + paso) & mascara;
                }
            }
        }
        let mut estados = vec![0u16; tamano];
        let mut cuenta = acumulado.clone();
        for (u, &s) in simbolo_en.iter().enumerate() {
            let s = s as usize;
            estados[cuenta[s]] = (tamano + u) as u16;
            cuenta[s] += 1;
        }
        let mut simbolos = vec![(0i64, 0i64); norm.len()];
        let mut total: i64 = 0;
        for (s, &c) in norm.iter().enumerate() {
            match c {
                0 => simbolos[s] = ((((log + 1) as i64) << 16) - tamano as i64, 0),
                -1 | 1 => {
                    simbolos[s] = (((log as i64) << 16) - tamano as i64, total - 1);
                    total += 1;
                }
                _ => {
                    let c = c as i64;
                    let max_bits = log as i64 - (63 - ((c - 1) as u64).leading_zeros() as i64);
                    let minimo = c << max_bits;
                    simbolos[s] = ((max_bits << 16) - minimo, total - c);
                    total += c;
                }
            }
        }
        TablaFse { log, estados, simbolos }
    }

    fn iniciar(&self, simbolo: usize) -> u64 {
        let (delta_bits, delta_estado) = self.simbolos[simbolo];
        let nbits = (delta_bits + (1 << 15)) >> 16;
        let valor = (nbits << 16) - delta_bits;
        self.estados[((valor >> nbits) + delta_estado) as usize] as u64
    }

    fn codificar(&self, b: &mut Bits, estado: &mut u64, simbolo: usize) {
        let (delta_bits, delta_estado) = self.simbolos[simbolo];
        let nbits = ((*estado as i64 + delta_bits) >> 16) as u32;
        b.poner(*estado, nbits);
        *estado = self.estados[((*estado >> nbits) as i64 + delta_estado) as usize] as u64;
    }

    fn cerrar(&self, b: &mut Bits, estado: u64) {
        b.poner(estado, self.log);
    }
}

fn codigo_en(base: &[u32], valor: u32) -> usize {
    base.iter().rposition(|&b| b <= valor).unwrap_or(0)
}

/// Un bloque comprimido de zstd: literales crudos y secuencias con las
/// tablas predefinidas. `piezas` cubre `d` entero.
fn bloque_zstd(d: &[u8], piezas: &[Pieza]) -> Vec<u8> {
    let mut lits: Vec<u8> = Vec::new();
    // (largo de literales, largo de coincidencia, desplazamiento)
    let mut secs: Vec<(u32, u32, u32)> = Vec::new();
    let mut acumulados_lit = 0u32;
    for p in piezas {
        lits.extend_from_slice(&d[p.inicio..p.inicio + p.literales]);
        acumulados_lit += p.literales as u32;
        if p.largo > 0 {
            secs.push((acumulados_lit, p.largo as u32, p.distancia as u32));
            acumulados_lit = 0;
        }
    }
    let mut v = Vec::new();
    // Sección de literales crudos.
    let n = lits.len();
    if n < 32 {
        v.push((n << 3) as u8);
    } else if n < 4096 {
        v.push((1 << 2 | (n & 0xF) << 4) as u8);
        v.push((n >> 4) as u8);
    } else {
        v.push((3 << 2 | (n & 0xF) << 4) as u8);
        v.push((n >> 4) as u8);
        v.push((n >> 12) as u8);
    }
    v.extend_from_slice(&lits);
    // Cantidad de secuencias.
    let ns = secs.len();
    if ns < 128 {
        v.push(ns as u8);
    } else if ns < 0x7F00 {
        v.push(((ns >> 8) + 128) as u8);
        v.push(ns as u8);
    } else {
        v.push(255);
        v.push((ns - 0x7F00) as u8);
        v.push(((ns - 0x7F00) >> 8) as u8);
    }
    if ns == 0 {
        return v;
    }
    v.push(0); // las tres tablas predefinidas
    let t_ll = TablaFse::nueva(&LL_PREDEF, 6);
    let t_ml = TablaFse::nueva(&ML_PREDEF, 6);
    let t_of = TablaFse::nueva(&OF_PREDEF, 5);
    let codigos: Vec<(usize, usize, usize, u32)> = secs
        .iter()
        .map(|&(ll, ml, of)| {
            let of_valor = of + 3;
            let c_of = 31 - of_valor.leading_zeros();
            (codigo_en(&LL_BASE, ll), codigo_en(&ML_BASE, ml), c_of as usize, of_valor)
        })
        .collect();
    let mut b = Bits::nuevo();
    let ultimo = ns - 1;
    let (cl, cm, co, ov) = codigos[ultimo];
    let mut e_ml = t_ml.iniciar(cm);
    let mut e_of = t_of.iniciar(co);
    let mut e_ll = t_ll.iniciar(cl);
    let (ll, ml, _) = secs[ultimo];
    b.poner((ll - LL_BASE[cl]) as u64, LL_BITS[cl] as u32);
    b.poner((ml - ML_BASE[cm]) as u64, ML_BITS[cm] as u32);
    b.poner((ov - (1 << co)) as u64, co as u32);
    for i in (0..ultimo).rev() {
        let (cl, cm, co, ov) = codigos[i];
        let (ll, ml, _) = secs[i];
        t_of.codificar(&mut b, &mut e_of, co);
        t_ml.codificar(&mut b, &mut e_ml, cm);
        t_ll.codificar(&mut b, &mut e_ll, cl);
        b.poner((ll - LL_BASE[cl]) as u64, LL_BITS[cl] as u32);
        b.poner((ml - ML_BASE[cm]) as u64, ML_BITS[cm] as u32);
        b.poner((ov - (1 << co)) as u64, co as u32);
    }
    t_ml.cerrar(&mut b, e_ml);
    t_of.cerrar(&mut b, e_of);
    t_ll.cerrar(&mut b, e_ll);
    b.poner(1, 1); // marca de fin
    v.extend_from_slice(&b.terminar());
    v
}

/// Un marco zstd de un segmento con el tamaño del contenido, en bloques de
/// a lo sumo 128 KiB (comprimidos o crudos, lo que sea más chico).
pub fn zstd(d: &[u8]) -> Vec<u8> {
    const BLOQUE: usize = 128 * 1024;
    let mut v = Vec::with_capacity(d.len() / 2 + 16);
    v.extend_from_slice(&0xFD2F_B528u32.to_le_bytes());
    // Descriptor: tamaño del contenido en 4 bytes (FCS = 2), un segmento.
    v.push(0b1010_0000);
    v.extend_from_slice(&(d.len() as u32).to_le_bytes());
    if d.is_empty() {
        // Un bloque crudo vacío y último.
        v.extend_from_slice(&[1, 0, 0]);
        return v;
    }
    let bloques: Vec<&[u8]> = d.chunks(BLOQUE).collect();
    let cantidad = bloques.len();
    let mut ventana_inicio = 0usize;
    for (i, trozo) in bloques.iter().enumerate() {
        let ultimo = (i + 1 == cantidad) as u32;
        // Las coincidencias pueden ir a bloques anteriores del marco: se
        // analiza todo lo anterior y este bloque, y se toman las piezas de
        // este bloque.
        let fin = ventana_inicio + trozo.len();
        let piezas_todo = analizar(&d[..fin], d.len(), 65536);
        let mut piezas: Vec<Pieza> = Vec::new();
        let mut pos = 0usize;
        for p in piezas_todo {
            let fin_p = p.inicio + p.literales + p.largo;
            if fin_p <= ventana_inicio {
                pos = fin_p;
                continue;
            }
            if pos < ventana_inicio {
                // Una pieza que cruza el comienzo del bloque: se corta en
                // literales desde el comienzo.
                let resto = fin_p - ventana_inicio;
                piezas.push(Pieza { inicio: ventana_inicio, literales: resto, largo: 0, distancia: 0 });
                pos = fin_p;
                continue;
            }
            piezas.push(p);
            pos = fin_p;
        }
        let comprimido = bloque_zstd(&d[..fin], &piezas);
        if comprimido.len() < trozo.len() {
            let cab = ultimo | (2 << 1) | ((comprimido.len() as u32) << 3);
            v.extend_from_slice(&cab.to_le_bytes()[..3]);
            v.extend_from_slice(&comprimido);
        } else {
            let cab = ultimo | ((trozo.len() as u32) << 3);
            v.extend_from_slice(&cab.to_le_bytes()[..3]);
            v.extend_from_slice(trozo);
        }
        ventana_inicio = fin;
    }
    v
}
