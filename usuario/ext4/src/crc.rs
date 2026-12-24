//! Sumas de comprobación del formato: CRC-32C (Castagnoli) para todo lo que
//! lleva `metadata_csum` y el diario, y CRC-16 (polinomio 0xA001) para los
//! descriptores de grupo de los volúmenes con `uninit_bg`.
//!
//! Las dos son «crudas»: la semilla entra tal cual y el resultado sale sin
//! inversión final, que es como las usa el formato (la semilla inicial de un
//! volumen es `crc32c(!0, uuid)`).
//!
//! El CRC-32C lo calcula la instrucción `crc32` del procesador (SSE4.2, sobre
//! registros generales), que hace esa misma cuenta de a ocho bytes; en uno que
//! no la tenga, la tabla.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicU8, Ordering};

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

const SIN_MIRAR: u8 = 0;
const CON_INSTRUCCION: u8 = 1;
const SIN_INSTRUCCION: u8 = 2;

static INSTRUCCION: AtomicU8 = AtomicU8::new(SIN_MIRAR);

/// Si el procesador tiene la instrucción `crc32`. Se le pregunta una sola vez.
fn hay_instruccion() -> bool {
    match INSTRUCCION.load(Ordering::Relaxed) {
        SIN_MIRAR => {
            let hay = __cpuid(1).ecx & (1 << 20) != 0;
            INSTRUCCION.store(if hay { CON_INSTRUCCION } else { SIN_INSTRUCCION }, Ordering::Relaxed);
            hay
        }
        v => v == CON_INSTRUCCION,
    }
}

/// CRC-32C de `datos` continuando desde `semilla`.
pub fn crc32c(semilla: u32, datos: &[u8]) -> u32 {
    if hay_instruccion() { crc32c_instruccion(semilla, datos) } else { crc32c_tabla(semilla, datos) }
}

/// Solo con `hay_instruccion`.
fn crc32c_instruccion(semilla: u32, datos: &[u8]) -> u32 {
    let mut c = semilla as u64;
    let (palabras, resto) = datos.as_chunks::<8>();
    for p in palabras {
        let v = u64::from_le_bytes(*p);
        // SAFETY: solo cambia el registro `c`, y el procesador tiene la instrucción.
        unsafe {
            asm!("crc32 {c}, {v}", c = inout(reg) c, v = in(reg) v, options(pure, nomem, nostack, preserves_flags));
        }
    }
    let mut c = c as u32;
    for &b in resto {
        // SAFETY: igual que arriba.
        unsafe {
            asm!("crc32 {c:e}, {b}", c = inout(reg) c, b = in(reg_byte) b, options(pure, nomem, nostack, preserves_flags));
        }
    }
    c
}

fn crc32c_tabla(semilla: u32, datos: &[u8]) -> u32 {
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
