//! Aritmética de paridad de RAID5 y RAID6 sobre franjas de bytes. La usan
//! `usuario/btrfs` y `usuario/raid`.
//!
//! P es el o exclusivo de las franjas de datos. Q es `Σ gⁱ·Dᵢ` en el cuerpo
//! de 256 elementos con el polinomio `x⁸ + x⁴ + x³ + x² + 1` (0x11d) y
//! generador `g = 2`, con `i` el lugar de la franja en el orden que fije cada
//! formato (lo publicado sobre RAID-6; ver I-034).
//!
//! No reserva memoria: quien llama pone las franjas.

/// Exponentes (repetidos, para sumar logaritmos sin reducir) y logaritmos.
const fn tablas() -> ([u8; 512], [u8; 256]) {
    let mut exp = [0u8; 512];
    let mut log = [0u8; 256];
    let mut x: u32 = 1;
    let mut i = 0;
    while i < 255 {
        exp[i] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x11d;
        }
        i += 1;
    }
    while i < 512 {
        exp[i] = exp[i - 255];
        i += 1;
    }
    (exp, log)
}

const TABLAS: ([u8; 512], [u8; 256]) = tablas();
static EXP: [u8; 512] = TABLAS.0;
static LOG: [u8; 256] = TABLAS.1;

fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    EXP[LOG[a as usize] as usize + LOG[b as usize] as usize]
}

/// `g^e`.
fn pot(e: usize) -> u8 {
    EXP[e % 255]
}

fn inv(a: u8) -> u8 {
    EXP[(255 - LOG[a as usize] as usize) % 255]
}

/// Producto de todos los bytes posibles por `c`: una consulta por byte.
fn tabla_de(c: u8) -> [u8; 256] {
    let mut t = [0u8; 256];
    for (v, x) in t.iter_mut().enumerate() {
        *x = mul(c, v as u8);
    }
    t
}

/// `destino ^= origen`.
pub fn sumar(destino: &mut [u8], origen: &[u8]) {
    let n = destino.len().min(origen.len());
    let (palabras, resto) = destino[..n].as_chunks_mut::<8>();
    let (otras, resto_otras) = origen[..n].as_chunks::<8>();
    for (d, o) in palabras.iter_mut().zip(otras) {
        *d = (u64::from_ne_bytes(*d) ^ u64::from_ne_bytes(*o)).to_ne_bytes();
    }
    for (d, o) in resto.iter_mut().zip(resto_otras) {
        *d ^= *o;
    }
}

/// `destino ^= gⁱ·origen`: la parte de la franja de lugar `i` en Q.
pub fn sumar_por(destino: &mut [u8], origen: &[u8], i: usize) {
    let factor = pot(i);
    if factor == 1 {
        return sumar(destino, origen);
    }
    let t = tabla_de(factor);
    for (d, o) in destino.iter_mut().zip(origen) {
        *d ^= t[*o as usize];
    }
}

/// Con `franja = Q ⊕ Σ_{k≠x} gᵏ·Dₖ`, la deja en `Dₓ`.
pub fn dividir(franja: &mut [u8], x: usize) {
    let t = tabla_de(inv(pot(x)));
    for d in franja.iter_mut() {
        *d = t[*d as usize];
    }
}

/// Rearma dos franjas de datos `x < y`. Entran `pxy = P ⊕ Σ Dₖ` y
/// `qxy = Q ⊕ Σ gᵏ·Dₖ` (sumas sobre las demás); salen `qxy = Dₓ` y
/// `pxy = D_y`.
pub fn rearmar_dos(pxy: &mut [u8], qxy: &mut [u8], x: usize, y: usize) {
    // A = g^(y-x) / (g^(y-x) ⊕ 1), B = g^-x / (g^(y-x) ⊕ 1)
    let gyx = pot(y - x);
    let den = inv(gyx ^ 1);
    let a = tabla_de(mul(gyx, den));
    let b = tabla_de(mul(inv(pot(x)), den));
    for (p, q) in pxy.iter_mut().zip(qxy.iter_mut()) {
        let dx = a[*p as usize] ^ b[*q as usize];
        *p ^= dx;
        *q = dx;
    }
}
