//! Lo que recorre muchos píxeles seguidos, de a cuatro con SSE2, que tiene
//! toda x86_64. El compilador no usa registros vectoriales en este destino,
//! así que solo el texto del ensamblador los toca. Ningún programa que corra
//! programas de Linux puede enlazar este crate: pisaría sus registros.

use core::arch::asm;

use crate::mezclar_opaco;

/// Mezcla `bloques` grupos de cuatro píxeles de `origen` sobre `destino`, con
/// los mismos resultados que `mezclar_opaco`. `avance` es lo que se corre
/// `origen` en cada grupo, en bytes (0: siempre los mismos cuatro).
///
/// # Seguridad
/// `destino` tiene `bloques * 4` píxeles; `origen`, cuatro por cada avance (o
/// cuatro si no avanza). `bloques` no es 0 y `cobertura` no pasa de 255.
unsafe fn mezclar_bloques(destino: *mut u32, origen: *const u32, avance: usize, bloques: usize, cobertura: u32) {
    // SEGURIDAD: los rangos los garantiza quien llama. En xmm0 el origen y en
    // xmm1 el destino; cada mitad (dos píxeles) se abre a carriles de 16 bits,
    // donde 255 × 255 cabe.
    unsafe {
        asm!(
            "movd xmm6, {cobertura:e}",
            "pshuflw xmm6, xmm6, 0",
            "punpcklqdq xmm6, xmm6",
            "pxor xmm7, xmm7",
            // Ocho veces 255, ocho veces 1 y el alfa opaco de cuatro píxeles.
            "pcmpeqw xmm5, xmm5",
            "psrlw xmm5, 8",
            "pcmpeqw xmm4, xmm4",
            "psrlw xmm4, 15",
            "pcmpeqd xmm3, xmm3",
            "pslld xmm3, 24",
            "2:",
            "movdqu xmm0, [{o}]",
            "movdqu xmm1, [{d}]",
            // Dos píxeles de abajo: el resultado queda en xmm2 y en xmm8 la
            // marca de los de alfa 0, que dejan el destino como estaba.
            "movdqa xmm2, xmm0",
            "punpcklbw xmm2, xmm7",
            "pshuflw xmm8, xmm2, 0xff",
            "pshufhw xmm8, xmm8, 0xff",
            "pmullw xmm8, xmm6",
            "movdqa xmm9, xmm8",
            "psrlw xmm9, 8",
            "paddw xmm8, xmm4",
            "paddw xmm8, xmm9",
            "psrlw xmm8, 8",
            "pmullw xmm2, xmm8",
            "movdqa xmm9, xmm5",
            "psubw xmm9, xmm8",
            "movdqa xmm10, xmm1",
            "punpcklbw xmm10, xmm7",
            "pmullw xmm10, xmm9",
            "paddw xmm2, xmm10",
            "movdqa xmm9, xmm2",
            "psrlw xmm9, 8",
            "paddw xmm2, xmm4",
            "paddw xmm2, xmm9",
            "psrlw xmm2, 8",
            "pcmpeqw xmm8, xmm7",
            // Los dos de arriba, igual, en xmm11 y xmm12.
            "movdqa xmm11, xmm0",
            "punpckhbw xmm11, xmm7",
            "pshuflw xmm12, xmm11, 0xff",
            "pshufhw xmm12, xmm12, 0xff",
            "pmullw xmm12, xmm6",
            "movdqa xmm9, xmm12",
            "psrlw xmm9, 8",
            "paddw xmm12, xmm4",
            "paddw xmm12, xmm9",
            "psrlw xmm12, 8",
            "pmullw xmm11, xmm12",
            "movdqa xmm9, xmm5",
            "psubw xmm9, xmm12",
            "movdqa xmm10, xmm1",
            "punpckhbw xmm10, xmm7",
            "pmullw xmm10, xmm9",
            "paddw xmm11, xmm10",
            "movdqa xmm9, xmm11",
            "psrlw xmm9, 8",
            "paddw xmm11, xmm4",
            "paddw xmm11, xmm9",
            "psrlw xmm11, 8",
            "pcmpeqw xmm12, xmm7",
            // Se juntan las mitades y se escoge entre lo mezclado y el destino.
            "packuswb xmm2, xmm11",
            "por xmm2, xmm3",
            "packsswb xmm8, xmm12",
            "pand xmm1, xmm8",
            "pandn xmm8, xmm2",
            "por xmm8, xmm1",
            "movdqu [{d}], xmm8",
            "add {d}, 16",
            "add {o}, {avance}",
            "dec {n}",
            "jnz 2b",
            d = inout(reg) destino => _,
            o = inout(reg) origen => _,
            n = inout(reg) bloques => _,
            avance = in(reg) avance,
            cobertura = in(reg) cobertura,
            options(nostack),
        );
    }
}

/// `origen` sobre `destino`, píxel a píxel, como `mezclar_opaco`.
pub fn mezclar_renglon(destino: &mut [u32], origen: &[u32], cobertura: u32) {
    let n = destino.len().min(origen.len());
    let (destino, origen) = (&mut destino[..n], &origen[..n]);
    let bloques = if cobertura <= 255 { n / 4 } else { 0 };
    if bloques != 0 {
        // SEGURIDAD: los dos tienen al menos `bloques * 4` píxeles.
        unsafe { mezclar_bloques(destino.as_mut_ptr(), origen.as_ptr(), 16, bloques, cobertura) };
    }
    for (d, o) in destino.iter_mut().zip(origen).skip(bloques * 4) {
        *d = mezclar_opaco(*d, *o, cobertura);
    }
}

/// Un solo color sobre `destino`, como `mezclar_opaco`.
pub fn tenir_renglon(destino: &mut [u32], color: u32, cobertura: u32) {
    let bloques = if cobertura <= 255 { destino.len() / 4 } else { 0 };
    if bloques != 0 {
        let cuatro = [color; 4];
        // SEGURIDAD: `destino` tiene `bloques * 4` píxeles y `cuatro` no avanza.
        unsafe { mezclar_bloques(destino.as_mut_ptr(), cuatro.as_ptr(), 0, bloques, cobertura) };
    }
    destino.iter_mut().skip(bloques * 4).for_each(|d| *d = mezclar_opaco(*d, color, cobertura));
}

/// Si todos los píxeles tienen alfa 255.
pub fn opaco(pixeles: &[u32]) -> bool {
    // Por tramos, para dejar de mirar al hallar uno que no lo es.
    pixeles.chunks(1024).all(|tramo| {
        let bloques = tramo.len() / 16;
        let mut juntos = [u32::MAX; 4];
        if bloques != 0 {
            // SEGURIDAD: lee `bloques * 16` píxeles del tramo y escribe los
            // cuatro de `juntos`.
            unsafe {
                asm!(
                    "pcmpeqd xmm0, xmm0",
                    "2:",
                    "movdqu xmm1, [{p}]",
                    "movdqu xmm2, [{p} + 16]",
                    "movdqu xmm3, [{p} + 32]",
                    "movdqu xmm4, [{p} + 48]",
                    "pand xmm1, xmm2",
                    "pand xmm3, xmm4",
                    "pand xmm0, xmm1",
                    "pand xmm0, xmm3",
                    "add {p}, 64",
                    "dec {n}",
                    "jnz 2b",
                    "movdqu [{juntos}], xmm0",
                    p = inout(reg) tramo.as_ptr() => _,
                    n = inout(reg) bloques => _,
                    juntos = in(reg) juntos.as_mut_ptr(),
                    options(nostack),
                );
            }
        }
        let y = juntos.iter().chain(&tramo[bloques * 16..]).fold(u32::MAX, |a, p| a & p);
        y >> 24 == 255
    })
}
