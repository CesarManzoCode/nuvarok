//! `libprueba.so`: biblioteca compartida con la que se prueba el cargador
//! dinámico. Cada cosa que exporta ejercita una forma de enlace:
//!
//! | Qué | Reubicación que produce |
//! |---|---|
//! | `prueba_sumar`, `prueba_llamar_programa` | `R_X86_64_GLOB_DAT` / `JUMP_SLOT` en el programa |
//! | `PRUEBA_CONTADOR`, `PRUEBA_ORDEN` | `R_X86_64_GLOB_DAT` de datos |
//! | `prueba_doble`, `prueba_anotar` (del programa) | `R_X86_64_GLOB_DAT` aquí, resueltas en el programa |
//! | `prueba_indirecta_local` (función indirecta oculta) | `R_X86_64_IRELATIVE` |
//! | `prueba_indirecta` (función indirecta exportada) | `R_X86_64_GLOB_DAT` hacia `STT_GNU_IFUNC` |
//! | `prueba_tls_ie_dir` (initial-exec) | `R_X86_64_TPOFF64` |
//! | `prueba_tls_gd_dir` (general-dynamic) | `R_X86_64_DTPMOD64`, `DTPOFF64` y `JUMP_SLOT` de `__tls_get_addr` |
//! | `inicio_biblioteca`, `fin_biblioteca` | `DT_INIT_ARRAY`, `DT_FINI_ARRAY` (`R_X86_64_RELATIVE`) |
//!
//! No usa la biblioteca de Nuvarok: solo `core`. Declaración:
//! `docs/declaraciones/prueba-dinamica.md`.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

/// Valor de la variable local de hilo de la biblioteca al nacer cada hilo.
pub const TLS_INICIAL: u64 = 0x2222;

#[panic_handler]
fn panico(_: &core::panic::PanicInfo) -> ! {
    // Sin consola propia: una instrucción inválida hace que el núcleo
    // muestre el fallo completo del proceso.
    // SEGURIDAD: `ud2` solo provoca la excepción.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

/// Vale 5 en el archivo; el iniciador lo pone en 7.
#[unsafe(no_mangle)]
pub static PRUEBA_CONTADOR: AtomicU64 = AtomicU64::new(5);

/// Cuenta iniciadores corridos: el de la biblioteca suma primero.
#[unsafe(no_mangle)]
pub static PRUEBA_ORDEN: AtomicU64 = AtomicU64::new(0);

/// Lo que vio el iniciador de la biblioteca en `PRUEBA_ORDEN` (antes de sumar).
#[unsafe(no_mangle)]
pub static PRUEBA_ORDEN_BIBLIOTECA: AtomicU64 = AtomicU64::new(u64::MAX);

unsafe extern "C" {
    /// Del programa: devuelve el doble.
    fn prueba_doble(x: u64) -> u64;
    /// Del programa: anota un evento en el canal del informe.
    fn prueba_anotar(evento: u64);
    fn indirecta_oculta() -> u64;
}

/// Evento que anota el finalizador de la biblioteca.
pub const EVENTO_FIN_BIBLIOTECA: u64 = 2;

#[unsafe(no_mangle)]
pub extern "C" fn prueba_sumar(a: u64, b: u64) -> u64 {
    a.wrapping_add(b)
}

/// Llama a una función del programa (símbolo que la biblioteca no define).
#[unsafe(no_mangle)]
pub extern "C" fn prueba_llamar_programa(x: u64) -> u64 {
    // SEGURIDAD: `prueba_doble` la define el programa con esta firma.
    unsafe { prueba_doble(x) }
}

/// Usa la función indirecta oculta (`R_X86_64_IRELATIVE`): devuelve 42.
#[unsafe(no_mangle)]
pub extern "C" fn prueba_indirecta_local() -> u64 {
    // SEGURIDAD: la define el ensamblador de abajo, sin argumentos.
    unsafe { indirecta_oculta() }
}

extern "C" fn cuarenta_y_dos() -> u64 {
    42
}

extern "C" fn cuarenta_y_tres() -> u64 {
    43
}

/// Resolvedor de la función indirecta oculta.
#[unsafe(no_mangle)]
pub extern "C" fn prueba_resolver_oculta() -> extern "C" fn() -> u64 {
    cuarenta_y_dos
}

/// Resolvedor de `prueba_indirecta`.
#[unsafe(no_mangle)]
pub extern "C" fn prueba_resolver_publica() -> extern "C" fn() -> u64 {
    cuarenta_y_tres
}

core::arch::global_asm!(
    // Funciones indirectas: el símbolo vale lo que su resolvedor.
    ".globl indirecta_oculta",
    ".hidden indirecta_oculta",
    ".type indirecta_oculta, @gnu_indirect_function",
    ".set indirecta_oculta, prueba_resolver_oculta",
    ".globl prueba_indirecta",
    ".type prueba_indirecta, @gnu_indirect_function",
    ".set prueba_indirecta, prueba_resolver_publica",
    // Variable local de hilo de la biblioteca.
    ".section .tdata,\"awT\",@progbits",
    ".p2align 3",
    ".globl prueba_tls_biblioteca",
    ".type prueba_tls_biblioteca, @object",
    ".size prueba_tls_biblioteca, 8",
    "prueba_tls_biblioteca: .quad 0x2222",
    // Dirección de la variable por initial-exec: desplazamiento desde el
    // puntero de hilo leído de la GOT (R_X86_64_TPOFF64).
    ".section .text.prueba_tls_ie_dir,\"ax\",@progbits",
    ".globl prueba_tls_ie_dir",
    ".type prueba_tls_ie_dir, @function",
    "prueba_tls_ie_dir:",
    "movq prueba_tls_biblioteca@GOTTPOFF(%rip), %rax",
    "addq %fs:0, %rax",
    "ret",
    ".size prueba_tls_ie_dir, . - prueba_tls_ie_dir",
    // Dirección de la variable por general-dynamic: __tls_get_addr con el
    // par (módulo, desplazamiento) de la GOT. La pila queda alineada a 16
    // en la llamada (entra desalineada en 8 y se empuja rbp).
    ".section .text.prueba_tls_gd_dir,\"ax\",@progbits",
    ".globl prueba_tls_gd_dir",
    ".type prueba_tls_gd_dir, @function",
    "prueba_tls_gd_dir:",
    "pushq %rbp",
    "movq %rsp, %rbp",
    ".byte 0x66",
    "leaq prueba_tls_biblioteca@TLSGD(%rip), %rdi",
    ".word 0x6666",
    "rex64 call __tls_get_addr@PLT",
    "popq %rbp",
    "ret",
    ".size prueba_tls_gd_dir, . - prueba_tls_gd_dir",
    options(att_syntax)
);

/// Iniciador: pone el contador en 7 y anota en qué orden corrió.
extern "C" fn inicio_biblioteca() {
    PRUEBA_CONTADOR.store(7, Ordering::Relaxed);
    let visto = PRUEBA_ORDEN.fetch_add(1, Ordering::Relaxed);
    PRUEBA_ORDEN_BIBLIOTECA.store(visto, Ordering::Relaxed);
}

/// Finalizador: le avisa al programa que corrió.
extern "C" fn fin_biblioteca() {
    // SEGURIDAD: `prueba_anotar` la define el programa con esta firma.
    unsafe { prueba_anotar(EVENTO_FIN_BIBLIOTECA) };
}

#[used]
#[unsafe(link_section = ".init_array")]
static INICIADOR: extern "C" fn() = inicio_biblioteca;

#[used]
#[unsafe(link_section = ".fini_array")]
static FINALIZADOR: extern "C" fn() = fin_biblioteca;
