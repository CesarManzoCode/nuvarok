//! WebP sin pérdida (VP8L).

use alloc::string::String;
use alloc::vec::Vec;

use super::{lienzo, medidas};

fn mal() -> String {
    String::from("WebP sin pérdida dañado")
}

/// Bits del menos significativo primero.
struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn leer(&mut self, n: u32) -> u32 {
        let mut v = 0;
        for k in 0..n {
            let b = self.d.get(self.pos / 8).map_or(0, |b| u32::from(b >> (self.pos % 8) & 1));
            v |= b << k;
            self.pos += 1;
        }
        v
    }

    fn agotado(&self) -> bool {
        self.pos > self.d.len() * 8
    }
}

/// Un código de Huffman canónico.
#[derive(Clone, Default)]
struct Codigo {
    cuantos: [u16; 16],
    simbolos: Vec<u16>,
}

impl Codigo {
    fn nuevo(largos: &[u8]) -> Codigo {
        let mut c = Codigo::default();
        for &l in largos {
            if l > 0 {
                c.cuantos[usize::from(l.min(15))] += 1;
            }
        }
        for l in 1..16 {
            c.simbolos.extend(largos.iter().enumerate().filter(|x| *x.1 == l as u8).map(|x| x.0 as u16));
        }
        c
    }

    fn uno(&self, b: &mut Bits<'_>) -> Result<u16, String> {
        // Con un solo símbolo no se lee nada.
        if let [s] = self.simbolos[..] {
            return Ok(s);
        }
        let (mut codigo, mut primero, mut indice) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            codigo |= b.leer(1) as i32;
            let n = i32::from(self.cuantos[l]);
            if codigo - primero < n {
                return self.simbolos.get((indice + codigo - primero) as usize).copied().ok_or_else(mal);
            }
            indice += n;
            primero = (primero + n) << 1;
            codigo <<= 1;
        }
        Err(mal())
    }
}

/// Lee un código de un alfabeto de `n` símbolos.
fn leer_codigo(b: &mut Bits<'_>, n: usize) -> Result<Codigo, String> {
    let mut largos = alloc::vec![0u8; n];
    if b.leer(1) == 1 {
        let dos = b.leer(1) == 1;
        let largo = if b.leer(1) == 1 { 8 } else { 1 };
        let s = b.leer(largo) as usize;
        *largos.get_mut(s).ok_or_else(mal)? = 1;
        if dos {
            let s = b.leer(8) as usize;
            *largos.get_mut(s).ok_or_else(mal)? = 1;
        }
        return Ok(Codigo::nuevo(&largos));
    }
    const ORDEN: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let mut de_largos = [0u8; 19];
    for &k in ORDEN.iter().take(4 + b.leer(4) as usize) {
        de_largos[k] = b.leer(3) as u8;
    }
    let codigo = Codigo::nuevo(&de_largos);
    let mut quedan = if b.leer(1) == 1 {
        let bits = 2 + 2 * b.leer(3);
        2 + b.leer(bits) as usize
    } else {
        n
    };
    let (mut i, mut antes) = (0, 8u8);
    while i < n && quedan > 0 {
        quedan -= 1;
        let s = codigo.uno(b)?;
        if s < 16 {
            largos[i] = s as u8;
            i += 1;
            if s != 0 {
                antes = s as u8;
            }
        } else {
            let (veces, valor) = match s {
                16 => (3 + b.leer(2), antes),
                17 => (3 + b.leer(3), 0),
                _ => (11 + b.leer(7), 0),
            };
            for _ in 0..veces {
                *largos.get_mut(i).ok_or_else(mal)? = valor;
                i += 1;
            }
        }
        if b.agotado() {
            return Err(mal());
        }
    }
    Ok(Codigo::nuevo(&largos))
}

/// Las distancias cortas, como (fila, columna) respecto del píxel: `yx` con la
/// fila en los 4 bits altos y 8 - columna en los bajos.
const VECINOS: [u8; 120] = [
    0x18, 0x07, 0x17, 0x19, 0x28, 0x06, 0x27, 0x29, 0x16, 0x1a, 0x26, 0x2a, 0x38, 0x05, 0x37, 0x39, 0x15, 0x1b, 0x36, 0x3a,
    0x25, 0x2b, 0x48, 0x04, 0x47, 0x49, 0x14, 0x1c, 0x35, 0x3b, 0x46, 0x4a, 0x24, 0x2c, 0x58, 0x45, 0x4b, 0x34, 0x3c, 0x03,
    0x57, 0x59, 0x13, 0x1d, 0x56, 0x5a, 0x23, 0x2d, 0x44, 0x4c, 0x55, 0x5b, 0x33, 0x3d, 0x68, 0x02, 0x67, 0x69, 0x12, 0x1e,
    0x66, 0x6a, 0x22, 0x2e, 0x54, 0x5c, 0x43, 0x4d, 0x65, 0x6b, 0x32, 0x3e, 0x78, 0x01, 0x77, 0x79, 0x53, 0x5d, 0x11, 0x1f,
    0x64, 0x6c, 0x42, 0x4e, 0x76, 0x7a, 0x21, 0x2f, 0x75, 0x7b, 0x31, 0x3f, 0x63, 0x6d, 0x52, 0x5e, 0x00, 0x74, 0x7c, 0x41,
    0x4f, 0x10, 0x20, 0x62, 0x6e, 0x30, 0x73, 0x7d, 0x51, 0x5f, 0x40, 0x72, 0x7e, 0x61, 0x6f, 0x50, 0x71, 0x7f, 0x60, 0x70,
];

/// El largo o la distancia de un símbolo de prefijo.
fn prefijo(b: &mut Bits<'_>, s: u32) -> u32 {
    if s < 4 {
        return s + 1;
    }
    let extra = ((s - 2) >> 1).min(24);
    ((2 + (s & 1)) << extra) + b.leer(extra) + 1
}

/// Los píxeles de una imagen codificada; solo la principal puede tener varios
/// grupos de códigos.
fn datos(b: &mut Bits<'_>, ancho: usize, alto: usize, principal: bool) -> Result<Vec<u32>, String> {
    let bits_cache = if b.leer(1) == 1 {
        let n = b.leer(4);
        if !(1..=11).contains(&n) {
            return Err(mal());
        }
        n
    } else {
        0
    };
    let tam_cache = if bits_cache > 0 { 1usize << bits_cache } else { 0 };
    // Qué grupo de códigos usa cada bloque.
    let (mut bits_bloque, mut mapa, mut grupos) = (0, Vec::new(), 1usize);
    if principal && b.leer(1) == 1 {
        bits_bloque = b.leer(3) + 2;
        let w = ancho.div_ceil(1 << bits_bloque);
        let h = alto.div_ceil(1 << bits_bloque);
        mapa = datos(b, w, h, false)?.iter().map(|p| (p >> 8) & 0xFFFF).collect();
        grupos = mapa.iter().map(|&g| g as usize + 1).max().unwrap_or(1);
        if grupos > 4096 {
            return Err(mal());
        }
    }
    let mut codigos = Vec::new();
    for _ in 0..grupos {
        let mut g: [Codigo; 5] = Default::default();
        for (k, n) in [256 + 24 + tam_cache, 256, 256, 256, 40].into_iter().enumerate() {
            g[k] = leer_codigo(b, n)?;
        }
        codigos.push(g);
        if b.agotado() {
            return Err(mal());
        }
    }
    let total = ancho * alto;
    let mut p = lienzo(total)?;
    let mut cache = alloc::vec![0u32; tam_cache];
    let guardar = |cache: &mut [u32], v: u32| {
        if !cache.is_empty() {
            cache[(0x1E35_A7BDu32.wrapping_mul(v) >> (32 - bits_cache)) as usize] = v;
        }
    };
    let ancho_mapa = ancho.div_ceil(1 << bits_bloque);
    let mut i = 0;
    while i < total {
        let g = if mapa.is_empty() {
            0
        } else {
            mapa.get((i / ancho >> bits_bloque) * ancho_mapa + (i % ancho >> bits_bloque)).copied().unwrap_or(0) as usize
        };
        let c = codigos.get(g).ok_or_else(mal)?;
        let s = usize::from(c[0].uno(b)?);
        if s < 256 {
            let r = u32::from(c[1].uno(b)?);
            let az = u32::from(c[2].uno(b)?);
            let a = u32::from(c[3].uno(b)?);
            let v = a << 24 | r << 16 | (s as u32) << 8 | az;
            p[i] = v;
            guardar(&mut cache, v);
            i += 1;
        } else if s < 280 {
            let largo = prefijo(b, (s - 256) as u32) as usize;
            let d = u32::from(c[4].uno(b)?);
            let codigo = prefijo(b, d) as usize;
            let distancia = if codigo > 120 {
                codigo - 120
            } else {
                let v = usize::from(VECINOS[codigo - 1]);
                ((v >> 4) * ancho + 8).saturating_sub(v & 15).max(1)
            };
            if distancia > i || largo > total - i {
                return Err(mal());
            }
            for _ in 0..largo {
                p[i] = p[i - distancia];
                guardar(&mut cache, p[i]);
                i += 1;
            }
        } else {
            let v = *cache.get(s - 280).ok_or_else(mal)?;
            p[i] = v;
            guardar(&mut cache, v);
            i += 1;
        }
        if b.agotado() {
            return Err(mal());
        }
    }
    Ok(p)
}

enum Transformacion {
    /// (bits del bloque, modos).
    Prediccion(u32, Vec<u32>),
    Color(u32, Vec<u32>),
    Verde,
    /// (bits de empaquetado, ancho original, paleta).
    Indices(u32, usize, Vec<u32>),
}

fn media(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xFEFE_FEFE) >> 1) + (a & b)
}

fn sumar(a: u32, b: u32) -> u32 {
    let ag = (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00;
    let rb = (a & 0x00FF_00FF).wrapping_add(b & 0x00FF_00FF) & 0x00FF_00FF;
    ag | rb
}

fn por_canal(f: impl Fn(i32) -> i32) -> u32 {
    [24, 16, 8, 0].iter().fold(0, |v, &d| v | (f(d).clamp(0, 255) as u32) << d)
}

/// Lo que predice cada modo con los vecinos izquierdo, de arriba, arriba a la
/// izquierda y arriba a la derecha.
fn predecir(modo: u32, i: u32, a: u32, ai: u32, ad: u32) -> u32 {
    let de = |v: u32, d: i32| (v >> d & 255) as i32;
    match modo {
        1 => i,
        2 => a,
        3 => ad,
        4 => ai,
        5 => media(media(i, ad), a),
        6 => media(i, ai),
        7 => media(i, a),
        8 => media(ai, a),
        9 => media(a, ad),
        10 => media(media(i, ai), media(a, ad)),
        11 => {
            let lejos = |x: u32| (0..4).map(|k| (de(a, 8 * k) + de(i, 8 * k) - de(ai, 8 * k) - de(x, 8 * k)).abs()).sum::<i32>();
            if lejos(i) < lejos(a) { i } else { a }
        }
        12 => por_canal(|d| de(i, d) + de(a, d) - de(ai, d)),
        13 => {
            let m = media(i, a);
            por_canal(|d| de(m, d) + (de(m, d) - de(ai, d)) / 2)
        }
        _ => 0xFF00_0000,
    }
}

fn deshacer(t: &Transformacion, p: &mut Vec<u32>, ancho: &mut usize, alto: usize) -> Result<(), String> {
    let w = *ancho;
    match t {
        Transformacion::Verde => {
            for v in p.iter_mut() {
                let g = *v >> 8 & 255;
                *v = sumar(*v, g << 16 | g);
            }
        }
        Transformacion::Prediccion(bits, modos) => {
            let wm = w.div_ceil(1 << bits);
            for y in 0..alto {
                for x in 0..w {
                    let k = y * w + x;
                    let previsto = if y == 0 {
                        if x == 0 { 0xFF00_0000 } else { p[k - 1] }
                    } else if x == 0 {
                        p[k - w]
                    } else {
                        let modo = modos.get((y >> bits) * wm + (x >> bits)).map_or(0, |m| m >> 8 & 15);
                        // En la última columna, el de arriba a la derecha es el primero de la fila.
                        predecir(modo, p[k - 1], p[k - w], p[k - w - 1], p[k - w + 1])
                    };
                    p[k] = sumar(p[k], previsto);
                }
            }
        }
        Transformacion::Color(bits, datos) => {
            let wm = w.div_ceil(1 << bits);
            let delta = |t: u32, c: u32| (i32::from(t as u8 as i8) * i32::from(c as u8 as i8)) >> 5;
            for y in 0..alto {
                for x in 0..w {
                    let e = datos.get((y >> bits) * wm + (x >> bits)).copied().unwrap_or(0);
                    let v = &mut p[y * w + x];
                    let g = *v >> 8 & 255;
                    let r = ((*v >> 16 & 255) as i32 + delta(e & 255, g)) as u32 & 255;
                    let az = ((*v & 255) as i32 + delta(e >> 8 & 255, g) + delta(e >> 16 & 255, r)) as u32 & 255;
                    *v = (*v & 0xFF00_FF00) | r << 16 | az;
                }
            }
        }
        Transformacion::Indices(bits, original, paleta) => {
            let mut salida = lienzo(original * alto)?;
            let por_pixel = 8 >> bits;
            let mascara = (1u32 << por_pixel) - 1;
            for y in 0..alto {
                for x in 0..*original {
                    let junto = p.get(y * w + (x >> bits)).map_or(0, |v| v >> 8 & 255);
                    let i = junto >> ((x & ((1 << bits) - 1)) * por_pixel) & mascara;
                    salida[y * original + x] = paleta.get(i as usize).copied().unwrap_or(0);
                }
            }
            *p = salida;
            *ancho = *original;
        }
    }
    Ok(())
}

/// Un flujo VP8L sin su cabecera de medidas (también el de la transparencia).
pub(super) fn sin_cabecera(d: &[u8], ancho: u32, alto: u32) -> Result<Vec<u32>, String> {
    let mut b = Bits { d, pos: 0 };
    cuerpo(&mut b, ancho as usize, alto as usize)
}

fn cuerpo(b: &mut Bits<'_>, ancho: usize, alto: usize) -> Result<Vec<u32>, String> {
    let mut w = ancho;
    let mut transformaciones = Vec::new();
    let mut vistas = 0u8;
    while b.leer(1) == 1 {
        let tipo = b.leer(2);
        if vistas & (1 << tipo) != 0 {
            return Err(mal());
        }
        vistas |= 1 << tipo;
        transformaciones.push(match tipo {
            0 | 1 => {
                let bits = b.leer(3) + 2;
                let m = datos(b, w.div_ceil(1 << bits), alto.div_ceil(1 << bits), false)?;
                if tipo == 0 { Transformacion::Prediccion(bits, m) } else { Transformacion::Color(bits, m) }
            }
            2 => Transformacion::Verde,
            _ => {
                let n = b.leer(8) as usize + 1;
                let mut paleta = datos(b, n, 1, false)?;
                for k in 1..paleta.len() {
                    paleta[k] = sumar(paleta[k], paleta[k - 1]);
                }
                let bits = match n {
                    1..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                let original = w;
                w = w.div_ceil(1 << bits);
                Transformacion::Indices(bits, original, paleta)
            }
        });
    }
    let mut p = datos(b, w, alto, true)?;
    for t in transformaciones.iter().rev() {
        deshacer(t, &mut p, &mut w, alto)?;
    }
    Ok(p)
}

/// El contenido de un trozo `VP8L`.
pub(super) fn descodificar(d: &[u8]) -> Result<(u32, u32, Vec<u32>), String> {
    let mut b = Bits { d, pos: 0 };
    if b.leer(8) != 0x2F {
        return Err(mal());
    }
    let (ancho, alto) = (b.leer(14) + 1, b.leer(14) + 1);
    medidas(ancho, alto)?;
    let _con_alfa = b.leer(1);
    if b.leer(3) != 0 {
        return Err(mal());
    }
    Ok((ancho, alto, cuerpo(&mut b, ancho as usize, alto as usize)?))
}
