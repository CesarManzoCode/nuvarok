//! Entrada por `syscall` y salida a modo usuario.
//!
//! Zona protegida: el ensamblador de `nuvarok_cpu_entrada_syscall` (ver la
//! declaración `cpu`). MSR (I-008, sección 5):
//!
//! - STAR[47:32] = 0x08 (SYSCALL carga CS 0x08 y SS 0x10); STAR[63:48] = 0x10
//!   (SYSRET de 64 bits carga CS 0x20|3 y SS 0x18|3).
//! - LSTAR = `nuvarok_cpu_entrada_syscall`. CSTAR apunta a la misma entrada:
//!   Nuvarok no tiene segmento de código de 32 bits, así que ningún programa
//!   puede ejecutar `syscall` en modo de compatibilidad.
//! - SFMASK limpia IF, TF, DF, AC y NT: la entrada empieza con interrupciones
//!   apagadas, sin paso a paso, con DF limpio y con SMAP cerrado.
//!
//! La entrada: SWAPGS, guarda el rsp de usuario en `gs:[16]`, toma la pila del
//! núcleo de `gs:[8]` y arma el mismo `MarcoInterrupcion` que las
//! interrupciones (vector = `VECTOR_LLAMADA_SISTEMA`, rip = rcx, rflags = r11,
//! CS y SS de usuario). Hasta tener la pila del núcleo solo puede llegar una
//! NMI, un machine check o un doble fallo, que usan pilas IST y la entrada
//! paranoica.
//!
//! # La trampa de SYSRET con RIP no canónica
//! SYSRET carga RIP desde rcx. Si rcx no es canónica, en Intel el #GP ocurre
//! todavía en anillo 0 pero con la pila y el GS del usuario ya cargados: un
//! programa que logre esa RIP toma el núcleo (CVE-2012-0217). En AMD el #GP
//! ocurre ya en anillo 3 y no hay riesgo, pero el núcleo no depende de eso:
//! solo sale por SYSRET si RIP está dentro del espacio de usuario, CS y SS son
//! los de usuario y RFLAGS no tiene TF ni RF. En cualquier otro caso sale por
//! IRETQ, cuyo marco ya está saneado (`MarcoInterrupcion::sanear_para_usuario`).
//!
//! # SYSRET destruye rcx y r11
//! SYSRET carga RIP desde rcx y RFLAGS desde r11, así que solo devuelve bien
//! un marco en el que rcx ya vale RIP y r11 ya vale RFLAGS, que es lo que deja
//! `syscall` en una llamada normal. Un marco reemplazado entero (entrada o
//! salida del modo huésped, `AvisoVolver`, la entrega de un aviso) trae otros
//! valores en rcx y r11 que el programa espera recuperar: esos vuelven por IRETQ.

use core::arch::{asm, global_asm};

use super::entradas::{self, MarcoInterrupcion, VECTOR_LLAMADA_SISTEMA, es_canonica};
use super::gdt::{BASE_SYSRET, SELECTOR_CODIGO_NUCLEO, SELECTOR_CODIGO_USUARIO, SELECTOR_DATOS_USUARIO};
use super::caracteristicas::{LIMPIAR_CON_VERW, SELECTOR_VERW};
use super::percpu;
use super::registros::{self, msr, rflags};
use comun::llamadas::RegistrosGenerales;

/// Bits de RFLAGS que SYSCALL limpia al entrar.
pub const MASCARA_SFMASK: u64 = rflags::IF | rflags::TF | rflags::DF | rflags::AC | rflags::NT;

unsafe extern "C" {
    /// Entrada de `syscall` (LSTAR).
    safe static nuvarok_cpu_entrada_syscall: u8;
}

/// Programa STAR, LSTAR, CSTAR y SFMASK en esta CPU.
///
/// # Seguridad
/// Interrupciones apagadas; GDT, GS y TSS propios ya cargados (la entrada usa
/// `gs:[8]` y los selectores de la GDT).
pub(super) unsafe fn activar_en_esta_cpu() {
    let entrada = if super::mitigaciones::plan().entradas_blindadas() {
        (&raw const super::entradas_blindadas::nuvarok_blindada_syscall) as u64
    } else {
        (&raw const nuvarok_cpu_entrada_syscall) as u64
    };
    let star = (u64::from(BASE_SYSRET) << 48) | (u64::from(SELECTOR_CODIGO_NUCLEO) << 32);
    // SEGURIDAD: los selectores respetan el orden que exige SYSRET (ver
    // `gdt`), la entrada es código del núcleo y SFMASK apaga IF.
    unsafe {
        registros::escribir_msr(msr::STAR, star);
        registros::escribir_msr(msr::LSTAR, entrada);
        registros::escribir_msr(msr::CSTAR, entrada);
        registros::escribir_msr(msr::SFMASK, MASCARA_SFMASK);
    }
}

/// Destino de la entrada de `syscall`. Devuelve 1 si se puede volver con
/// SYSRET (y deja rcx = rip y r11 = rflags), 0 si hay que volver con IRETQ.
pub(super) extern "C" fn atender_llamada(marco: &mut MarcoInterrupcion) -> u8 {
    // SEGURIDAD: se entra desde usuario sin candados tomados y con la pila del
    // núcleo del hilo; el núcleo atiende llamadas con interrupciones habilitadas.
    crate::tareas::entrada_desde_usuario();
    unsafe { registros::habilitar_interrupciones() };
    crate::llamadas::despachar(marco);
    registros::deshabilitar_interrupciones();
    entradas::preparar_vuelta_usuario(marco);
    if puede_volver_con_sysret(marco) {
        marco.rcx = marco.rip;
        marco.r11 = marco.rflags;
        1
    } else {
        0
    }
}

/// SYSRET solo con RIP de usuario (ver la trampa arriba) y con rcx y r11 que
/// ya valen RIP y RFLAGS (ver "SYSRET destruye rcx y r11").
fn puede_volver_con_sysret(marco: &MarcoInterrupcion) -> bool {
    marco.rip_de_usuario()
        && marco.cs == u64::from(SELECTOR_CODIGO_USUARIO)
        && marco.ss == u64::from(SELECTOR_DATOS_USUARIO)
        && marco.rflags & (rflags::TF | rflags::RF) == 0
        && marco.rcx == marco.rip
        && marco.r11 == marco.rflags
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_syscall, "ax"
    .balign 16
    .globl nuvarok_cpu_entrada_syscall
nuvarok_cpu_entrada_syscall:
    swapgs
    movq %rsp, %gs:{rsp_usuario}
    movq %gs:{pila_nucleo}, %rsp
    /* Pila sombra del núcleo: SYSCALL dejó SSP en 0; SETSSBSY toma el
       testigo de PL0_SSP (el del hilo), lo marca ocupado y lo carga. Antes
       de cualquier `call`. */
    cmpb $0, %gs:{sombra}
    je 1f
    setssbsy
1:
    pushq ${ss_usuario}
    pushq %gs:{rsp_usuario}
    pushq %r11
    pushq ${cs_usuario}
    pushq %rcx
    pushq $0
    pushq ${vector}
    "#,
    entradas::guardar_generales!(),
    r#"
    cld
    movq %rsp, %rdi
    movq %rsp, %rbx
    andq $-16, %rsp
    call {atender}
    movq %rbx, %rsp
    testb %al, %al
    jz nuvarok_cpu_volver_a_usuario
    /* SYSRET no libera el testigo del supervisor (IRETQ sí): se libera
       aquí, con SSP de vuelta en el testigo; queda SSP = 0 hasta SYSRET,
       que carga el de usuario. rax se repone abajo desde el marco. */
    cmpb $0, %gs:{sombra}
    je 3f
    xorl %eax, %eax
    rdsspq %rax
    clrssbsy (%rax)
3:
    "#,
    entradas::restaurar_generales!(),
    r#"
    movq 40(%rsp), %rsp
    swapgs
    cmpb $0, {verw}(%rip)
    je 2f
    verw {selector_verw}(%rip)
2:
    sysretq
    .popsection
    "#,
    rsp_usuario = const percpu::DESPL_RSP_USUARIO,
    pila_nucleo = const percpu::DESPL_PILA_NUCLEO,
    ss_usuario = const SELECTOR_DATOS_USUARIO as u64,
    cs_usuario = const SELECTOR_CODIGO_USUARIO as u64,
    vector = const VECTOR_LLAMADA_SISTEMA,
    sombra = const percpu::DESPL_PILA_SOMBRA,
    atender = sym atender_llamada,
    verw = sym LIMPIAR_CON_VERW,
    selector_verw = sym SELECTOR_VERW,
    options(att_syntax)
);

/// Entra a modo usuario con los registros dados: pone FS base y la GS base de
/// usuario (en KERNEL_GS_BASE, que SWAPGS intercambia al salir), arma un
/// marco saneado con todos los registros generales de `regs` (ningún registro
/// general conserva valores del núcleo) y sale por IRETQ.
///
/// # Seguridad
/// - `tareas` ya fijó la pila del núcleo del hilo (`percpu::fijar_pila_nucleo`)
///   y cargó su espacio de direcciones y su estado vectorial.
/// - No hay candados tomados ni nada en la pila actual que deba sobrevivir: la
///   pila se abandona.
pub unsafe fn entrar_usuario(regs: &RegistrosGenerales) -> ! {
    registros::deshabilitar_interrupciones();
    assert!(
        percpu::actual().pila_nucleo() != 0,
        "entrar_usuario: la pila del núcleo del hilo no está fijada"
    );
    let mut marco = MarcoInterrupcion::default();
    marco.desde_registros(regs);
    marco.vector = 0;
    marco.sanear_para_usuario();
    let fs_base = if es_canonica(regs.fs_base) { regs.fs_base } else { 0 };
    let gs_base = if es_canonica(regs.gs_base) { regs.gs_base } else { 0 };
    // SEGURIDAD: las dos bases son canónicas (si no, WRMSR daría #GP) y son
    // del programa; GS_BASE del núcleo no se toca hasta la SWAPGS de salida.
    unsafe {
        registros::escribir_msr(msr::FS_BASE, fs_base);
        registros::escribir_msr(msr::KERNEL_GS_BASE, gs_base);
    }
    let salida = if super::mitigaciones::plan().entradas_blindadas() {
        super::entradas_blindadas::nuvarok_blindada_volver_a_usuario as *const () as u64
    } else {
        entradas::nuvarok_cpu_volver_a_usuario as *const () as u64
    };
    // SEGURIDAD: `marco` es un `MarcoInterrupcion` completo de usuario en la
    // pila actual; la salida común lo saca con POP/IRETQ desde `rsp`, con
    // interrupciones apagadas y GS del núcleo, que es lo que espera.
    //
    // Con pila sombra del núcleo, el `iretq` libera el testigo del supervisor
    // solo si el puntero de la pila sombra está en él, y aquí está en medio
    // de la cadena de llamadas que se abandona: se libera el testigo de
    // `PL0_SSP` (si lo estaba, por ejemplo desde una llamada) y se vuelve a
    // tomar con SETSSBSY, que deja el puntero en él.
    unsafe {
        asm!(
            "cmp byte ptr gs:[{sombra}], 0",
            "je 2f",
            "mov ecx, {pl0}",
            "rdmsr",
            "shl rdx, 32",
            "or rax, rdx",
            "clrssbsy [rax]",
            "setssbsy",
            "2:",
            "mov rsp, rdi",
            "jmp rsi",
            sombra = const percpu::DESPL_PILA_SOMBRA,
            pl0 = const msr::PL0_SSP,
            in("rdi") &raw const marco,
            in("rsi") salida,
            options(noreturn)
        );
    }
}
