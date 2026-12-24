//! Sumas de comprobación de Btrfs: crc32c (la de siempre), xxhash64, sha256
//! y blake2b de 256 bits. Cada una escrita a partir de su especificación
//! pública (ver I-034); sha256 es la de la caja `cripto`.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicU8, Ordering};

pub use compresion::xxhash::{Xxhash64, xxhash64};
pub use cripto::sha256::sha256;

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
    if hay_instruccion_crc32c() {
        // SAFETY: CPUID dijo que el procesador tiene la instrucción.
        return unsafe { crc32c_instruccion(estado, datos) };
    }
    for &b in datos {
        estado = TABLA_CRC32C[((estado ^ b as u32) & 0xFF) as usize] ^ (estado >> 8);
    }
    estado
}

/// Si el procesador tiene la instrucción `crc32` (SSE4.2), que calcula este
/// mismo polinomio sobre registros generales. CPUID se pregunta una vez.
fn hay_instruccion_crc32c() -> bool {
    /// 0 sin preguntar, 1 no la tiene, 2 la tiene.
    static HAY: AtomicU8 = AtomicU8::new(0);
    match HAY.load(Ordering::Relaxed) {
        0 => {
            let hay = __cpuid(1).ecx & (1 << 20) != 0;
            HAY.store(if hay { 2 } else { 1 }, Ordering::Relaxed);
            hay
        }
        n => n == 2,
    }
}

/// `crc32c_crudo` con la instrucción, de a ocho bytes.
///
/// # Safety
/// El procesador debe tener SSE4.2.
unsafe fn crc32c_instruccion(estado: u32, datos: &[u8]) -> u32 {
    let mut e = u64::from(estado);
    let (ochos, resto) = datos.as_chunks::<8>();
    for trozo in ochos {
        // SAFETY: la instrucción existe (contrato de la función) y solo opera
        // sobre los dos registros.
        unsafe { asm!("crc32 {e}, {v}", e = inout(reg) e, v = in(reg) u64::from_le_bytes(*trozo), options(pure, nomem, nostack, preserves_flags)) };
    }
    for &b in resto {
        // SAFETY: como arriba.
        unsafe { asm!("crc32 {e:e}, {v}", e = inout(reg) e, v = in(reg_byte) b, options(pure, nomem, nostack, preserves_flags)) };
    }
    e as u32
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

fn leer64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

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
