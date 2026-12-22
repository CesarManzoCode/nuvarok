//! Las rondas de AES con las instrucciones del procesador. El resto del
//! código no usa registros vectoriales (coma flotante por software), así que
//! van en ensamblador y solo se llaman tras comprobar CPUID. El núcleo guarda
//! el estado vectorial de cada hilo.

use core::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};
use core::arch::global_asm;

#[allow(unused_unsafe)]
fn hoja1_ecx() -> u32 {
    // SEGURIDAD: CPUID está en todo procesador de 64 bits.
    unsafe { __cpuid(1) }.ecx
}

pub(crate) fn hay_aesni() -> bool {
    hoja1_ecx() & (1 << 25) != 0
}

#[allow(unused_unsafe)]
pub(crate) fn hay_vaes() -> bool {
    let c1 = hoja1_ecx();
    // AES-NI, OSXSAVE y AVX.
    if c1 & (1 << 25) == 0 || c1 & (1 << 27) == 0 || c1 & (1 << 28) == 0 {
        return false;
    }
    // SEGURIDAD: con OSXSAVE, XGETBV está permitido; CPUID siempre lo está.
    unsafe {
        // El núcleo tiene que guardar los registros XMM e YMM (XCR0 bits 1 y 2).
        if _xgetbv(0) & 6 != 6 || __cpuid(0).eax < 7 {
            return false;
        }
        let h = __cpuid_count(7, 0);
        h.ebx & (1 << 5) != 0 && h.ecx & (1 << 9) != 0
    }
}

// rdi = claves de ronda, rsi = número de rondas, rdx = datos, rcx = bloques.
// Ocho bloques a la vez mientras haya, para llenar la tubería del procesador.
macro_rules! rutina_aesni {
    ($nombre:literal, $ronda:literal, $ultima:literal) => {
        global_asm!(
            concat!(".section .text.", $nombre, ",\"ax\",@progbits"),
            concat!(".global ", $nombre),
            concat!($nombre, ":"),
            "2:",
            "cmp rcx, 8",
            "jb 5f",
            "movdqu xmm8, [rdi]",
            ".irp i,0,1,2,3,4,5,6,7",
            "movdqu xmm\\i, [rdx + 16*\\i]",
            "pxor xmm\\i, xmm8",
            ".endr",
            "mov rax, 1",
            "lea r8, [rdi + 16]",
            "3:",
            "movdqu xmm8, [r8]",
            ".irp i,0,1,2,3,4,5,6,7",
            concat!($ronda, " xmm\\i, xmm8"),
            ".endr",
            "add r8, 16",
            "inc rax",
            "cmp rax, rsi",
            "jb 3b",
            "movdqu xmm8, [r8]",
            ".irp i,0,1,2,3,4,5,6,7",
            concat!($ultima, " xmm\\i, xmm8"),
            "movdqu [rdx + 16*\\i], xmm\\i",
            ".endr",
            "add rdx, 128",
            "sub rcx, 8",
            "jmp 2b",
            "5:",
            "test rcx, rcx",
            "jz 9f",
            "movdqu xmm0, [rdx]",
            "movdqu xmm8, [rdi]",
            "pxor xmm0, xmm8",
            "mov rax, 1",
            "lea r8, [rdi + 16]",
            "6:",
            "movdqu xmm8, [r8]",
            concat!($ronda, " xmm0, xmm8"),
            "add r8, 16",
            "inc rax",
            "cmp rax, rsi",
            "jb 6b",
            "movdqu xmm8, [r8]",
            concat!($ultima, " xmm0, xmm8"),
            "movdqu [rdx], xmm0",
            "add rdx, 16",
            "dec rcx",
            "jmp 5b",
            "9:",
            "pxor xmm8, xmm8",
            "ret",
            ".text",
        );
    };
}

rutina_aesni!("nv_aesni_cifrar", "aesenc", "aesenclast");
rutina_aesni!("nv_aesni_descifrar", "aesdec", "aesdeclast");

// Lo mismo con registros de 256 bits: `rcx` cuenta grupos de 16 bloques.
macro_rules! rutina_vaes {
    ($nombre:literal, $ronda:literal, $ultima:literal) => {
        global_asm!(
            concat!(".section .text.", $nombre, ",\"ax\",@progbits"),
            concat!(".global ", $nombre),
            concat!($nombre, ":"),
            "2:",
            "test rcx, rcx",
            "jz 9f",
            "vbroadcasti128 ymm8, [rdi]",
            ".irp i,0,1,2,3,4,5,6,7",
            "vpxor ymm\\i, ymm8, [rdx + 32*\\i]",
            ".endr",
            "mov rax, 1",
            "lea r8, [rdi + 16]",
            "3:",
            "vbroadcasti128 ymm8, [r8]",
            ".irp i,0,1,2,3,4,5,6,7",
            concat!($ronda, " ymm\\i, ymm\\i, ymm8"),
            ".endr",
            "add r8, 16",
            "inc rax",
            "cmp rax, rsi",
            "jb 3b",
            "vbroadcasti128 ymm8, [r8]",
            ".irp i,0,1,2,3,4,5,6,7",
            concat!($ultima, " ymm\\i, ymm\\i, ymm8"),
            "vmovdqu [rdx + 32*\\i], ymm\\i",
            ".endr",
            "add rdx, 256",
            "dec rcx",
            "jmp 2b",
            "9:",
            "vzeroall",
            "ret",
            ".text",
        );
    };
}

rutina_vaes!("nv_vaes_cifrar", "vaesenc", "vaesenclast");
rutina_vaes!("nv_vaes_descifrar", "vaesdec", "vaesdeclast");

unsafe extern "C" {
    fn nv_aesni_cifrar(claves: *const u8, rondas: usize, datos: *mut u8, bloques: usize);
    fn nv_aesni_descifrar(claves: *const u8, rondas: usize, datos: *mut u8, bloques: usize);
    fn nv_vaes_cifrar(claves: *const u8, rondas: usize, datos: *mut u8, grupos: usize);
    fn nv_vaes_descifrar(claves: *const u8, rondas: usize, datos: *mut u8, grupos: usize);
}

/// Quien llama ya comprobó [`hay_aesni`] (al crear la clave).
pub(crate) fn aesni(claves: &[u8; 240], rondas: usize, datos: &mut [u8], cifrar: bool) {
    let f = if cifrar { nv_aesni_cifrar } else { nv_aesni_descifrar };
    // SEGURIDAD: hay AES-NI; las claves tienen `16·(rondas+1) <= 240` bytes y
    // la rutina toca justo los `len/16` bloques de `datos`.
    unsafe { f(claves.as_ptr(), rondas, datos.as_mut_ptr(), datos.len() / 16) }
}

/// Quien llama ya comprobó [`hay_vaes`]. Lo que no llena un grupo de 16
/// bloques va por AES-NI.
pub(crate) fn vaes(claves: &[u8; 240], rondas: usize, datos: &mut [u8], cifrar: bool) {
    let f = if cifrar { nv_vaes_cifrar } else { nv_vaes_descifrar };
    let grupos = datos.len() / 256;
    // SEGURIDAD: como en [`aesni`], con grupos enteros de 256 bytes.
    unsafe { f(claves.as_ptr(), rondas, datos.as_mut_ptr(), grupos) }
    aesni(claves, rondas, &mut datos[grupos * 256..], cifrar);
}
