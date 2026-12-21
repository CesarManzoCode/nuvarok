//! Las funciones de hash de los directorios con índice (htree): el hash de un
//! nombre decide en qué bloque hoja del directorio vive. Son parte del formato:
//! cualquier otro sistema que monte el volumen calcula lo mismo, así que
//! tienen que dar exactamente los mismos números.
//!
//! Variantes: 0 «legacy», 1 «half MD4», 2 «TEA», y sus versiones con bytes sin
//! signo (3, 4 y 5). El volumen dice en `s_flags` si los nombres con bytes
//! altos se tratan con o sin signo.

pub const HASH_LEGACY: u8 = 0;
pub const HASH_MEDIO_MD4: u8 = 1;
pub const HASH_TEA: u8 = 2;
pub const HASH_LEGACY_SIN_SIGNO: u8 = 3;
pub const HASH_MEDIO_MD4_SIN_SIGNO: u8 = 4;
pub const HASH_TEA_SIN_SIGNO: u8 = 5;

/// Último valor de hash que se usa como marca de fin de directorio.
const FIN_HASH_32: u32 = 0x7FFF_FFFF;

/// Resultado: hash principal (el que ordena el índice) y hash secundario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultadoHash {
    pub hash: u32,
    pub menor: u32,
}

fn f(x: u32, y: u32, z: u32) -> u32 {
    z ^ (x & (y ^ z))
}

fn g(x: u32, y: u32, z: u32) -> u32 {
    (x & y).wrapping_add((x ^ y) & z)
}

fn h(x: u32, y: u32, z: u32) -> u32 {
    x ^ y ^ z
}

fn ronda(fun: fn(u32, u32, u32) -> u32, a: u32, b: u32, c: u32, d: u32, x: u32, s: u32) -> u32 {
    a.wrapping_add(fun(b, c, d)).wrapping_add(x).rotate_left(s)
}

/// Transformación «half MD4» sobre 4 palabras de estado y 8 de entrada.
fn medio_md4(buf: &mut [u32; 4], e: &[u32; 8]) {
    const K2: u32 = 0x5A82_7999;
    const K3: u32 = 0x6ED9_EBA1;
    let (mut a, mut b, mut c, mut d) = (buf[0], buf[1], buf[2], buf[3]);
    a = ronda(f, a, b, c, d, e[0], 3);
    d = ronda(f, d, a, b, c, e[1], 7);
    c = ronda(f, c, d, a, b, e[2], 11);
    b = ronda(f, b, c, d, a, e[3], 19);
    a = ronda(f, a, b, c, d, e[4], 3);
    d = ronda(f, d, a, b, c, e[5], 7);
    c = ronda(f, c, d, a, b, e[6], 11);
    b = ronda(f, b, c, d, a, e[7], 19);

    a = ronda(g, a, b, c, d, e[1].wrapping_add(K2), 3);
    d = ronda(g, d, a, b, c, e[3].wrapping_add(K2), 5);
    c = ronda(g, c, d, a, b, e[5].wrapping_add(K2), 9);
    b = ronda(g, b, c, d, a, e[7].wrapping_add(K2), 13);
    a = ronda(g, a, b, c, d, e[0].wrapping_add(K2), 3);
    d = ronda(g, d, a, b, c, e[2].wrapping_add(K2), 5);
    c = ronda(g, c, d, a, b, e[4].wrapping_add(K2), 9);
    b = ronda(g, b, c, d, a, e[6].wrapping_add(K2), 13);

    a = ronda(h, a, b, c, d, e[3].wrapping_add(K3), 3);
    d = ronda(h, d, a, b, c, e[7].wrapping_add(K3), 9);
    c = ronda(h, c, d, a, b, e[2].wrapping_add(K3), 11);
    b = ronda(h, b, c, d, a, e[6].wrapping_add(K3), 15);
    a = ronda(h, a, b, c, d, e[1].wrapping_add(K3), 3);
    d = ronda(h, d, a, b, c, e[5].wrapping_add(K3), 9);
    c = ronda(h, c, d, a, b, e[0].wrapping_add(K3), 11);
    b = ronda(h, b, c, d, a, e[4].wrapping_add(K3), 15);

    buf[0] = buf[0].wrapping_add(a);
    buf[1] = buf[1].wrapping_add(b);
    buf[2] = buf[2].wrapping_add(c);
    buf[3] = buf[3].wrapping_add(d);
}

/// Transformación TEA: 16 vueltas sobre dos palabras de estado.
fn tea(buf: &mut [u32; 4], e: &[u32; 4]) {
    let mut suma: u32 = 0;
    let (mut b0, mut b1) = (buf[0], buf[1]);
    for _ in 0..16 {
        suma = suma.wrapping_add(0x9E37_79B9);
        b0 = b0.wrapping_add(
            (b1 << 4).wrapping_add(e[0]) ^ b1.wrapping_add(suma) ^ (b1 >> 5).wrapping_add(e[1]),
        );
        b1 = b1.wrapping_add(
            (b0 << 4).wrapping_add(e[2]) ^ b0.wrapping_add(suma) ^ (b0 >> 5).wrapping_add(e[3]),
        );
    }
    buf[0] = buf[0].wrapping_add(b0);
    buf[1] = buf[1].wrapping_add(b1);
}

/// Convierte un trozo del nombre en `n` palabras de entrada.
fn texto_a_palabras(msg: &[u8], salida: &mut [u32], sin_signo: bool) {
    let largo = msg.len() as u32;
    let mut pad = largo | (largo << 8);
    pad |= pad << 16;
    let mut val = pad;
    let mut num = salida.len() as isize;
    let tope = msg.len().min(salida.len() * 4);
    let mut pos = 0usize;
    for (i, &byte) in msg[..tope].iter().enumerate() {
        let c: u32 = if sin_signo { byte as u32 } else { byte as i8 as i32 as u32 };
        val = c.wrapping_add(val << 8);
        if i % 4 == 3 {
            salida[pos] = val;
            pos += 1;
            val = pad;
            num -= 1;
        }
    }
    num -= 1;
    if num >= 0 {
        salida[pos] = val;
        pos += 1;
    }
    num -= 1;
    while num >= 0 {
        salida[pos] = pad;
        pos += 1;
        num -= 1;
    }
}

fn hash_legacy(nombre: &[u8], sin_signo: bool) -> u32 {
    let mut h0: u32 = 0x12A3_FE2D;
    let mut h1: u32 = 0x37AB_E8F9;
    for &byte in nombre {
        let c: u32 = if sin_signo { byte as u32 } else { byte as i8 as i32 as u32 };
        let mut hash = h1.wrapping_add(h0 ^ c.wrapping_mul(7_152_373));
        if hash & 0x8000_0000 != 0 {
            hash = hash.wrapping_sub(0x7FFF_FFFF);
        }
        h1 = h0;
        h0 = hash;
    }
    h0 << 1
}

/// Calcula el hash de `nombre` con la variante `version` y la semilla del
/// volumen (`s_hash_seed`; si son cuatro ceros se usa la semilla de fábrica).
pub fn calcular(version: u8, semilla: &[u32; 4], nombre: &[u8]) -> ResultadoHash {
    let mut buf: [u32; 4] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    if semilla.iter().any(|&s| s != 0) {
        buf = *semilla;
    }
    let sin_signo = matches!(version, HASH_LEGACY_SIN_SIGNO | HASH_MEDIO_MD4_SIN_SIGNO | HASH_TEA_SIN_SIGNO);
    let mut hash: u32;
    let mut menor: u32 = 0;
    match version {
        HASH_LEGACY | HASH_LEGACY_SIN_SIGNO => {
            hash = hash_legacy(nombre, sin_signo);
        }
        HASH_MEDIO_MD4 | HASH_MEDIO_MD4_SIN_SIGNO => {
            let mut resto = nombre;
            let mut entrada = [0u32; 8];
            while !resto.is_empty() {
                texto_a_palabras(resto, &mut entrada, sin_signo);
                medio_md4(&mut buf, &entrada);
                let n = resto.len().min(32);
                resto = &resto[n..];
            }
            hash = buf[1];
            menor = buf[2];
        }
        _ => {
            let mut resto = nombre;
            let mut entrada = [0u32; 4];
            while !resto.is_empty() {
                texto_a_palabras(resto, &mut entrada, sin_signo);
                tea(&mut buf, &entrada);
                let n = resto.len().min(16);
                resto = &resto[n..];
            }
            hash = buf[0];
            menor = buf[1];
        }
    }
    hash &= !1;
    if hash == (FIN_HASH_32 << 1) {
        hash = (FIN_HASH_32 - 1) << 1;
    }
    ResultadoHash { hash, menor }
}

/// Si la variante existe (0 a 5).
pub fn version_conocida(version: u8) -> bool {
    version <= HASH_TEA_SIN_SIGNO
}

/// La variante con signo o sin signo según la bandera del volumen: las tres
/// primeras dependen de `s_flags` (los bytes altos del nombre); las demás ya
/// son sin signo.
pub fn version_efectiva(version: u8, sin_signo_del_volumen: bool) -> u8 {
    if version <= HASH_TEA && sin_signo_del_volumen {
        version + 3
    } else {
        version
    }
}
