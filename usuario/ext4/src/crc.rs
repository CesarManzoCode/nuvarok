//! Sumas de comprobación del formato: CRC-32C (Castagnoli) para todo lo que
//! lleva `metadata_csum` y el diario, y CRC-16 (polinomio 0xA001) para los
//! descriptores de grupo de los volúmenes con `uninit_bg`.
//!
//! Las dos son «crudas»: la semilla entra tal cual y el resultado sale sin
//! inversión final, que es como las usa el formato (la semilla inicial de un
//! volumen es `crc32c(!0, uuid)`).

const fn tabla32() -> [u32; 256] {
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

const fn tabla16() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u16;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xA001 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static T32: [u32; 256] = tabla32();
static T16: [u16; 256] = tabla16();

/// CRC-32C de `datos` continuando desde `semilla`.
pub fn crc32c(semilla: u32, datos: &[u8]) -> u32 {
    let mut c = semilla;
    for &b in datos {
        c = T32[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c
}

/// CRC-16 de `datos` continuando desde `semilla`.
pub fn crc16(semilla: u16, datos: &[u8]) -> u16 {
    let mut c = semilla;
    for &b in datos {
        c = T16[((c ^ b as u16) & 0xFF) as usize] ^ (c >> 8);
    }
    c
}
