//! CRC-32 (IEEE, el de gzip y xz) y CRC-64 (ECMA-182 reflejado, el de xz), por
//! partes: se empieza con 0 y se pasa cada vez el resultado anterior.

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

static T32: [u32; 256] = tabla32();
static T64: [u64; 256] = tabla64();

pub fn crc32(previo: u32, datos: &[u8]) -> u32 {
    let mut c = !previo;
    for &b in datos {
        c = T32[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

pub fn crc64(previo: u64, datos: &[u8]) -> u64 {
    let mut c = !previo;
    for &b in datos {
        c = T64[((c ^ u64::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}
