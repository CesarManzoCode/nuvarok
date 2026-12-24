//! CRC-32 (IEEE, el de gzip y xz) y CRC-64 (ECMA-182 reflejado, el de xz), por
//! partes: se empieza con 0 y se pasa cada vez el resultado anterior.
//! Van de 8 en 8 bytes con una tabla por posición («slicing-by-8»).

const fn tabla32() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

const fn tabla64() -> [u64; 256] {
    let mut t = [0u64; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u64;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xC96C_5795_D787_0F42 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

/// La tabla `k` es el efecto de un byte seguido de `k` bytes en cero.
const fn tablas32() -> [[u32; 256]; 8] {
    let mut t = [tabla32(); 8];
    let mut k = 1;
    while k < 8 {
        let mut i = 0;
        while i < 256 {
            let c = t[k - 1][i];
            t[k][i] = t[0][(c & 0xff) as usize] ^ (c >> 8);
            i += 1;
        }
        k += 1;
    }
    t
}

const fn tablas64() -> [[u64; 256]; 8] {
    let mut t = [tabla64(); 8];
    let mut k = 1;
    while k < 8 {
        let mut i = 0;
        while i < 256 {
            let c = t[k - 1][i];
            t[k][i] = t[0][(c & 0xff) as usize] ^ (c >> 8);
            i += 1;
        }
        k += 1;
    }
    t
}

static T32: [[u32; 256]; 8] = tablas32();
static T64: [[u64; 256]; 8] = tablas64();

pub fn crc32(previo: u32, datos: &[u8]) -> u32 {
    let mut c = !previo;
    let (palabras, resto) = datos.as_chunks::<8>();
    for p in palabras {
        let v = u64::from_le_bytes(*p) ^ u64::from(c);
        c = 0;
        for k in 0..8 {
            c ^= T32[7 - k][(v >> (8 * k)) as usize & 0xff];
        }
    }
    for &b in resto {
        c = T32[0][((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

pub fn crc64(previo: u64, datos: &[u8]) -> u64 {
    let mut c = !previo;
    let (palabras, resto) = datos.as_chunks::<8>();
    for p in palabras {
        let v = u64::from_le_bytes(*p) ^ c;
        c = 0;
        for k in 0..8 {
            c ^= T64[7 - k][(v >> (8 * k)) as usize & 0xff];
        }
    }
    for &b in resto {
        c = T64[0][((c ^ u64::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}
