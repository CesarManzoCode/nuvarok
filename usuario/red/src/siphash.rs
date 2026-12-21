//! SipHash-2-4: función de resumen con clave de 128 bits (Aumasson y
//! Bernstein, 2012). La pila la usa donde una función sin clave dejaría que
//! un atacante calcule lo que no debe adivinar: los números iniciales de
//! secuencia de TCP (RFC 6528), el desplazamiento de las marcas de tiempo, el
//! puerto de origen de las conexiones salientes (RFC 6056) y las cookies de SYN.
//!
//! Implementada a partir de la descripción del artículo, sin copiar código.

/// Resumen de 64 bits de `datos` con la clave de 16 bytes.
pub fn siphash24(clave: &[u8; 16], datos: &[u8]) -> u64 {
    let k0 = u64::from_le_bytes([clave[0], clave[1], clave[2], clave[3], clave[4], clave[5], clave[6], clave[7]]);
    let k1 = u64::from_le_bytes([clave[8], clave[9], clave[10], clave[11], clave[12], clave[13], clave[14], clave[15]]);
    let mut v0 = k0 ^ 0x736f_6d65_7073_6575;
    let mut v1 = k1 ^ 0x646f_7261_6e64_6f6d;
    let mut v2 = k0 ^ 0x6c79_6765_6e65_7261;
    let mut v3 = k1 ^ 0x7465_6462_7974_6573;

    #[inline(always)]
    fn ronda(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
        *v0 = v0.wrapping_add(*v1);
        *v1 = v1.rotate_left(13);
        *v1 ^= *v0;
        *v0 = v0.rotate_left(32);
        *v2 = v2.wrapping_add(*v3);
        *v3 = v3.rotate_left(16);
        *v3 ^= *v2;
        *v0 = v0.wrapping_add(*v3);
        *v3 = v3.rotate_left(21);
        *v3 ^= *v0;
        *v2 = v2.wrapping_add(*v1);
        *v1 = v1.rotate_left(17);
        *v1 ^= *v2;
        *v2 = v2.rotate_left(32);
    }

    let mut trozos = datos.chunks_exact(8);
    for t in &mut trozos {
        let m = u64::from_le_bytes([t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7]]);
        v3 ^= m;
        ronda(&mut v0, &mut v1, &mut v2, &mut v3);
        ronda(&mut v0, &mut v1, &mut v2, &mut v3);
        v0 ^= m;
    }
    let mut ultimo = (datos.len() as u64 & 0xff) << 56;
    for (k, b) in trozos.remainder().iter().enumerate() {
        ultimo |= u64::from(*b) << (8 * k);
    }
    v3 ^= ultimo;
    ronda(&mut v0, &mut v1, &mut v2, &mut v3);
    ronda(&mut v0, &mut v1, &mut v2, &mut v3);
    v0 ^= ultimo;
    v2 ^= 0xff;
    for _ in 0..4 {
        ronda(&mut v0, &mut v1, &mut v2, &mut v3);
    }
    v0 ^ v1 ^ v2 ^ v3
}
