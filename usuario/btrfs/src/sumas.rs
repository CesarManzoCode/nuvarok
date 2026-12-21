//! Sumas de comprobación de Btrfs: crc32c (la de siempre), xxhash64, sha256
//! y blake2b de 256 bits. Cada una escrita aquí a partir de su
//! especificación pública (ver I-034).

/// El tipo de suma de un volumen (campo `csum_type` del superbloque).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoSuma {
    Crc32c,
    Xxhash64,
    Sha256,
    Blake2b,
}

impl TipoSuma {
    pub fn desde_codigo(codigo: u16) -> Option<TipoSuma> {
        match codigo {
            0 => Some(TipoSuma::Crc32c),
            1 => Some(TipoSuma::Xxhash64),
            2 => Some(TipoSuma::Sha256),
            3 => Some(TipoSuma::Blake2b),
            _ => None,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            TipoSuma::Crc32c => "crc32c",
            TipoSuma::Xxhash64 => "xxhash64",
            TipoSuma::Sha256 => "sha256",
            TipoSuma::Blake2b => "blake2b",
        }
    }

    /// Bytes que ocupa la suma.
    pub fn tamano(self) -> usize {
        match self {
            TipoSuma::Crc32c => 4,
            TipoSuma::Xxhash64 => 8,
            TipoSuma::Sha256 | TipoSuma::Blake2b => 32,
        }
    }

    /// La suma de `datos`, en los primeros `tamano()` bytes del resultado.
    pub fn calcular(self, datos: &[u8]) -> [u8; 32] {
        let mut r = [0u8; 32];
        match self {
            TipoSuma::Crc32c => r[..4].copy_from_slice(&crc32c(datos).to_le_bytes()),
            TipoSuma::Xxhash64 => r[..8].copy_from_slice(&xxhash64(datos, 0).to_le_bytes()),
            TipoSuma::Sha256 => r = sha256(datos),
            TipoSuma::Blake2b => r = blake2b_256(datos),
        }
        r
    }
}

// ---------------------------------------------------------------------------
// CRC-32C (Castagnoli, polinomio reflejado 0x82F63B78)
// ---------------------------------------------------------------------------

const fn tabla_crc32c() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0x82F6_3B78 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static TABLA_CRC32C: [u32; 256] = tabla_crc32c();

/// Actualiza un estado de CRC-32C sin inversión inicial ni final (la forma
/// que usan los hashes de nombres y de referencias de datos).
pub fn crc32c_crudo(mut estado: u32, datos: &[u8]) -> u32 {
    for &b in datos {
        estado = TABLA_CRC32C[((estado ^ b as u32) & 0xFF) as usize] ^ (estado >> 8);
    }
    estado
}

/// CRC-32C estándar: estado inicial con todos los bits en 1 y resultado
/// invertido.
pub fn crc32c(datos: &[u8]) -> u32 {
    !crc32c_crudo(!0, datos)
}

/// Hash de un nombre de directorio o de atributo extendido.
pub fn hash_nombre(nombre: &[u8]) -> u64 {
    crc32c_crudo(!1u32, nombre) as u64
}

/// Hash de una referencia extendida de nodo: el número del padre (sus 32
/// bits bajos) es la semilla.
pub fn hash_ref_ext(padre: u64, nombre: &[u8]) -> u64 {
    crc32c_crudo(padre as u32, nombre) as u64
}

/// Hash de una referencia de datos (raíz, nodo, desplazamiento): el
/// desplazamiento de su clave en el árbol de extensiones.
pub fn hash_ref_datos(raiz: u64, nodo: u64, desp: u64) -> u64 {
    let alto = crc32c_crudo(!0, &raiz.to_le_bytes());
    let mut bajo = crc32c_crudo(!0, &nodo.to_le_bytes());
    bajo = crc32c_crudo(bajo, &desp.to_le_bytes());
    ((alto as u64) << 31) ^ (bajo as u64)
}

// ---------------------------------------------------------------------------
// xxHash64
// ---------------------------------------------------------------------------

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

fn ronda(acc: u64, entrada: u64) -> u64 {
    acc.wrapping_add(entrada.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1)
}

fn mezclar(acc: u64, v: u64) -> u64 {
    (acc ^ ronda(0, v)).wrapping_mul(P1).wrapping_add(P4)
}

fn leer64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

fn leer32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// xxHash64 de `datos` con `semilla`.
pub fn xxhash64(datos: &[u8], semilla: u64) -> u64 {
    let largo = datos.len();
    let mut o = 0usize;
    let mut h: u64;
    if largo >= 32 {
        let mut v1 = semilla.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = semilla.wrapping_add(P2);
        let mut v3 = semilla;
        let mut v4 = semilla.wrapping_sub(P1);
        while o + 32 <= largo {
            v1 = ronda(v1, leer64(datos, o));
            v2 = ronda(v2, leer64(datos, o + 8));
            v3 = ronda(v3, leer64(datos, o + 16));
            v4 = ronda(v4, leer64(datos, o + 24));
            o += 32;
        }
        h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        h = mezclar(h, v1);
        h = mezclar(h, v2);
        h = mezclar(h, v3);
        h = mezclar(h, v4);
    } else {
        h = semilla.wrapping_add(P5);
    }
    h = h.wrapping_add(largo as u64);
    while o + 8 <= largo {
        h ^= ronda(0, leer64(datos, o));
        h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        o += 8;
    }
    if o + 4 <= largo {
        h ^= (leer32(datos, o) as u64).wrapping_mul(P1);
        h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        o += 4;
    }
    while o < largo {
        h ^= (datos[o] as u64).wrapping_mul(P5);
        h = h.rotate_left(11).wrapping_mul(P1);
        o += 1;
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^= h >> 32;
    h
}

/// xxHash64 por partes (para sumas de contenido grandes que llegan en trozos).
pub struct Xxhash64 {
    v: [u64; 4],
    semilla: u64,
    total: u64,
    resto: [u8; 32],
    largo_resto: usize,
}

impl Xxhash64 {
    pub fn nuevo(semilla: u64) -> Xxhash64 {
        Xxhash64 {
            v: [
                semilla.wrapping_add(P1).wrapping_add(P2),
                semilla.wrapping_add(P2),
                semilla,
                semilla.wrapping_sub(P1),
            ],
            semilla,
            total: 0,
            resto: [0; 32],
            largo_resto: 0,
        }
    }

    fn bloque(&mut self, b: &[u8]) {
        for i in 0..4 {
            self.v[i] = ronda(self.v[i], leer64(b, i * 8));
        }
    }

    pub fn agregar(&mut self, mut datos: &[u8]) {
        self.total += datos.len() as u64;
        if self.largo_resto > 0 {
            let falta = 32 - self.largo_resto;
            let n = falta.min(datos.len());
            self.resto[self.largo_resto..self.largo_resto + n].copy_from_slice(&datos[..n]);
            self.largo_resto += n;
            datos = &datos[n..];
            if self.largo_resto == 32 {
                let r = self.resto;
                self.bloque(&r);
                self.largo_resto = 0;
            }
        }
        while datos.len() >= 32 {
            self.bloque(&datos[..32]);
            datos = &datos[32..];
        }
        self.resto[..datos.len()].copy_from_slice(datos);
        self.largo_resto = datos.len();
    }

    pub fn terminar(&self) -> u64 {
        let mut h = if self.total >= 32 {
            let [v1, v2, v3, v4] = self.v;
            let mut h = v1
                .rotate_left(1)
                .wrapping_add(v2.rotate_left(7))
                .wrapping_add(v3.rotate_left(12))
                .wrapping_add(v4.rotate_left(18));
            h = mezclar(h, v1);
            h = mezclar(h, v2);
            h = mezclar(h, v3);
            mezclar(h, v4)
        } else {
            self.semilla.wrapping_add(P5)
        };
        h = h.wrapping_add(self.total);
        let datos = &self.resto[..self.largo_resto];
        let mut o = 0;
        while o + 8 <= datos.len() {
            h ^= ronda(0, leer64(datos, o));
            h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
            o += 8;
        }
        if o + 4 <= datos.len() {
            h ^= (leer32(datos, o) as u64).wrapping_mul(P1);
            h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
            o += 4;
        }
        while o < datos.len() {
            h ^= (datos[o] as u64).wrapping_mul(P5);
            h = h.rotate_left(11).wrapping_mul(P1);
            o += 1;
        }
        h ^= h >> 33;
        h = h.wrapping_mul(P2);
        h ^= h >> 29;
        h = h.wrapping_mul(P3);
        h ^= h >> 32;
        h
    }
}

// ---------------------------------------------------------------------------
// SHA-256
// ---------------------------------------------------------------------------

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

fn sha256_bloque(h: &mut [u32; 8], b: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut bb, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K256[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & bb) ^ (a & c) ^ (bb & c);
        let t2 = s0.wrapping_add(maj);
        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = bb;
        bb = a;
        a = t1.wrapping_add(t2);
    }
    let v = [a, bb, c, d, e, f, g, hh];
    for i in 0..8 {
        h[i] = h[i].wrapping_add(v[i]);
    }
}

pub fn sha256(datos: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut o = 0;
    while o + 64 <= datos.len() {
        sha256_bloque(&mut h, &datos[o..o + 64]);
        o += 64;
    }
    let mut ultimo = [0u8; 128];
    let resto = datos.len() - o;
    ultimo[..resto].copy_from_slice(&datos[o..]);
    ultimo[resto] = 0x80;
    let total = if resto + 9 > 64 { 128 } else { 64 };
    let bits = (datos.len() as u64).wrapping_mul(8);
    ultimo[total - 8..total].copy_from_slice(&bits.to_be_bytes());
    sha256_bloque(&mut h, &ultimo[..64]);
    if total == 128 {
        sha256_bloque(&mut h, &ultimo[64..128]);
    }
    let mut r = [0u8; 32];
    for i in 0..8 {
        r[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    r
}

// ---------------------------------------------------------------------------
// BLAKE2b con resumen de 32 bytes, sin clave
// ---------------------------------------------------------------------------

const IV_B2: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

const SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

fn b2_g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

fn b2_comprimir(h: &mut [u64; 8], bloque: &[u8], contador: u128, ultimo: bool) {
    let mut m = [0u64; 16];
    for i in 0..16 {
        m[i] = leer64(bloque, i * 8);
    }
    let mut v = [0u64; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&IV_B2);
    v[12] ^= contador as u64;
    v[13] ^= (contador >> 64) as u64;
    if ultimo {
        v[14] = !v[14];
    }
    for s in SIGMA.iter() {
        b2_g(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
        b2_g(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
        b2_g(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
        b2_g(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
        b2_g(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
        b2_g(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
        b2_g(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
        b2_g(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

pub fn blake2b_256(datos: &[u8]) -> [u8; 32] {
    let mut h = IV_B2;
    // Parámetros: largo del resumen 32, sin clave, fan-out 1, profundidad 1.
    h[0] ^= 0x0101_0000 ^ 32;
    let mut contador: u128 = 0;
    let mut o = 0;
    // Todos los bloques completos menos el último (que se comprime con la
    // marca de final, aunque esté completo).
    while datos.len() - o > 128 {
        contador += 128;
        b2_comprimir(&mut h, &datos[o..o + 128], contador, false);
        o += 128;
    }
    let mut ultimo = [0u8; 128];
    let resto = datos.len() - o;
    ultimo[..resto].copy_from_slice(&datos[o..]);
    contador += resto as u128;
    b2_comprimir(&mut h, &ultimo, contador, true);
    let mut r = [0u8; 32];
    for i in 0..4 {
        r[i * 8..i * 8 + 8].copy_from_slice(&h[i].to_le_bytes());
    }
    r
}
