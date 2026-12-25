//! Entradas al núcleo para los procesadores que las normales no protegen.
//!
//! Zona protegida (ver la declaración `cpu`). Las normales (`entradas` y
//! `llamada_sistema`) valen donde el procesador ya separa núcleo y usuario;
//! estas las reemplazan enteras (IDT, LSTAR y salida a usuario) cuando
//! `mitigaciones::Plan::entradas_blindadas` lo dice, y agregan, cada cosa solo
//! si el plan la pide:
//!
//! - **Tablas separadas (Meltdown).** Cada espacio tiene dos raíces, en 8 KiB
//!   alineados: la del núcleo y, 4 KiB después, la de usuario, que del núcleo
//!   solo tiene lo que el procesador toca antes de cambiar de tabla: este
//!   código, la IDT, `PAGINA`, los `DatosCpu` y las pilas IST
//!   (`memoria::paginas::exponer_a_usuario`). El bit 12 de CR3 dice cuál está
//!   cargada, y el bit 11 separa sus PCID. Las interrupciones de usuario
//!   llegan a una pila chica dentro de `DatosCpu` y de ahí pasan a la del hilo.
//! - **IBRS en cada entrada** (Intel sin IBRS permanente), **IBPB en cada
//!   entrada** (AMD hasta Zen 2) y **borrado del historial de saltos** (BHI).
//! - **Una división propia** antes de volver a usuario (Zen 1, DIV0).
//! - **El índice de la CPU sin RDTSCP** en la entrada paranoica: del límite de
//!   un segmento de la GDT (`gdt::SELECTOR_INDICE`), que existe siempre.
//!
//! Orden de cada entrada: SWAPGS, CR3 del núcleo, pila del hilo, registros, y
//! las barreras antes de la primera llamada. La salida lo deshace al revés, y
//! desde que carga CR3 de usuario solo toca lo expuesto. En esa ventana solo
//! puede entrar una NMI, un machine check, un doble fallo o una depuración del
//! núcleo: la paranoica mira CR3, GS_BASE y SPEC_CTRL y los deja como estaban.

use core::arch::global_asm;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU64, Ordering};

use super::entradas::{DESPL_CS, DESPL_VECTOR, MARGEN_NMI, VECTOR_LLAMADA_SISTEMA, guardar_generales, restaurar_generales};
use super::gdt::{self, SELECTOR_CODIGO_USUARIO, SELECTOR_DATOS_NUCLEO, SELECTOR_DATOS_USUARIO};
use super::mitigaciones::plan;
use super::{idt, llamada_sistema, percpu, pila_sombra};

/// Lo que leen estas entradas con cualquiera de las dos tablas cargada: solo
/// banderas, nada secreto. Ocupa su página para no exponer a sus vecinos.
#[repr(C, align(4096))]
pub(super) struct Pagina {
    /// 0: hay tablas separadas y ya están en uso.
    aislar: AtomicU8,
    /// 1: IBRS en cada entrada.
    ibrs: AtomicU8,
    /// 2: IBPB en cada entrada.
    ibpb: AtomicU8,
    /// 3: rellenar el predictor de retornos después de IBPB.
    rellenar: AtomicU8,
    /// 4: borrar el historial de saltos en cada entrada.
    historial: AtomicU8,
    /// 5: dividir antes de volver a usuario.
    divisor: AtomicU8,
    /// 6: VERW antes de volver a usuario.
    verw: AtomicU8,
    /// 7: hay SMAP (`clac` existe).
    smap: AtomicU8,
    /// 8: selector de datos válido para VERW.
    selector: AtomicU16,
    /// 16: bits que se agregan a CR3 al pasar a la tabla del núcleo.
    mascara_cr3: AtomicU64,
}

const _: () = {
    assert!(core::mem::offset_of!(Pagina, smap) == 7);
    assert!(core::mem::offset_of!(Pagina, selector) == 8);
    assert!(core::mem::offset_of!(Pagina, mascara_cr3) == 16);
    assert!(size_of::<Pagina>() == 4096);
};

pub(super) static PAGINA: Pagina = Pagina {
    aislar: AtomicU8::new(0),
    ibrs: AtomicU8::new(0),
    ibpb: AtomicU8::new(0),
    rellenar: AtomicU8::new(0),
    historial: AtomicU8::new(0),
    divisor: AtomicU8::new(0),
    verw: AtomicU8::new(0),
    smap: AtomicU8::new(0),
    selector: AtomicU16::new(SELECTOR_DATOS_NUCLEO),
    mascara_cr3: AtomicU64::new(0),
};

unsafe extern "C" {
    safe static nuvarok_blindadas_inicio: u8;
    safe static nuvarok_blindadas_fin: u8;
    /// Primer trozo de entrada (vector 0); los demás siguen cada 16 bytes.
    pub(super) safe static nuvarok_blindada_vectores: u8;
    /// Entrada de `syscall`.
    pub(super) safe static nuvarok_blindada_syscall: u8;
    /// Salida a usuario, con el mismo contrato que `nuvarok_cpu_volver_a_usuario`.
    pub(super) fn nuvarok_blindada_volver_a_usuario() -> !;
}

/// Copia el plan a `PAGINA`, salvo las tablas separadas, que se encienden con
/// `aislar_ya` cuando existen. Antes de cargar la IDT.
pub(super) fn preparar() {
    let plan = plan();
    let c = super::caracteristicas();
    PAGINA.ibrs.store(plan.ibrs_en_entradas.into(), Ordering::Relaxed);
    PAGINA.ibpb.store(plan.ibpb_en_entradas.into(), Ordering::Relaxed);
    // Con pila sombra no hace falta: ella impide usar un retorno envenenado.
    let rellenar = plan.ibpb_en_entradas && !c.ibpb_retornos && !pila_sombra::nucleo_elegida();
    PAGINA.rellenar.store(rellenar.into(), Ordering::Relaxed);
    PAGINA.historial.store(plan.limpiar_historial.into(), Ordering::Relaxed);
    PAGINA.divisor.store(plan.limpiar_divisor.into(), Ordering::Relaxed);
    PAGINA.verw.store(plan.verw.into(), Ordering::Relaxed);
    PAGINA.smap.store(c.smap.into(), Ordering::Relaxed);
}

/// Arma lo que ve la tabla de usuario y enciende las tablas separadas. Con
/// todas las CPU en línea y antes de crear el primer espacio de usuario. Si el
/// plan no las pide, no hace nada.
pub fn aislar_ya() -> Result<(), comun::llamadas::Error> {
    use crate::memoria::{DirVirtual, PAGINA as TAMANO_PAGINA, paginas, pcid};
    if !plan().aislar {
        return Ok(());
    }
    let exponer = |inicio: u64, bytes: u64| paginas::exponer_a_usuario(DirVirtual(inicio), bytes.div_ceil(TAMANO_PAGINA));
    let inicio = (&raw const nuvarok_blindadas_inicio) as u64;
    exponer(inicio, (&raw const nuvarok_blindadas_fin) as u64 - inicio)?;
    exponer((&raw const PAGINA) as u64, size_of::<Pagina>() as u64)?;
    exponer(idt::direccion(), idt::TAMANO)?;
    for datos in percpu::todas() {
        exponer(core::ptr::from_ref(datos) as u64, size_of::<percpu::DatosCpu>() as u64)?;
        for n in 0..percpu::CANTIDAD_IST {
            let largo = super::smp::PAGINAS_IST as u64 * TAMANO_PAGINA;
            exponer(datos.pila_ist(n) - largo, largo)?;
        }
    }
    PAGINA.mascara_cr3.store(if pcid::activo() { 1 << 63 } else { 0 }, Ordering::Relaxed);
    PAGINA.aislar.store(1, Ordering::Release);
    crate::info!("cpu: tablas de páginas separadas para usuario (Meltdown), {} PCID", if pcid::activo() { "con" } else { "sin" });
    Ok(())
}

/// Barreras al entrar desde usuario, con los registros ya guardados y antes de
/// cualquier llamada. Usa rax, rcx y rdx. `$ibrs` dice si también pone IBRS.
macro_rules! barrera_ibrs {
    () => {
        r#"
        cmpb $0, {pagina}+1(%rip)
        je 81f
        movl $0x48, %ecx
        movq %gs:{spec_ctrl}, %rax
        orq $1, %rax
        movq %rax, %rdx
        shrq $32, %rdx
        wrmsr
    81:
        "#
    };
}

macro_rules! barreras_de_prediccion {
    () => {
        r#"
        cmpb $0, {pagina}+2(%rip)
        je 84f
        movl $0x49, %ecx
        movl $1, %eax
        xorl %edx, %edx
        wrmsr
        cmpb $0, {pagina}+3(%rip)
        je 84f
        movl $16, %ecx
    82:
        call 83f
    85:
        pause
        lfence
        jmp 85b
    83:
        call 86f
    87:
        pause
        lfence
        jmp 87b
    86:
        addq $16, %rsp
        decl %ecx
        jnz 82b
    84:
        cmpb $0, {pagina}+4(%rip)
        je 88f
        call nuvarok_blindada_borrar_historial
    88:
        lfence
        "#
    };
}

/// Lo último con la tabla y la pila del núcleo: quita IBRS, limpia el divisor
/// y, con tablas separadas, deja en la pila de entrada el marco de IRETQ y
/// los dos registros que hacen falta para cambiar CR3. `rsp` apunta al
/// `MarcoInterrupcion`; al terminar, a su `rip`, con todos los registros del
/// programa puestos y ya con CR3 de usuario.
macro_rules! dejar_el_nucleo {
    () => {
        concat!(
            r#"
        cmpb $0, {pagina}+1(%rip)
        je 91f
        movl $0x48, %ecx
        movq %gs:{spec_ctrl}, %rax
        movq %rax, %rdx
        shrq $32, %rdx
        wrmsr
    91:
        cmpb $0, {pagina}+5(%rip)
        je 92f
        xorl %edx, %edx
        movl $1, %eax
        movl $1, %ecx
        divl %ecx
    92:
        cmpb $0, {pagina}(%rip)
        je 93f
        movq %gs:0, %rdi
        addq ${tope_entrada}, %rdi
        movq 168(%rsp), %rax
        movq %rax, -8(%rdi)
        movq 160(%rsp), %rax
        movq %rax, -16(%rdi)
        movq 152(%rsp), %rax
        movq %rax, -24(%rdi)
        movq 144(%rsp), %rax
        movq %rax, -32(%rdi)
        movq 136(%rsp), %rax
        movq %rax, -40(%rdi)
        movq 112(%rsp), %rax
        movq %rax, -48(%rdi)
        movq 72(%rsp), %rax
        movq %rax, -56(%rdi)
        "#,
            restaurar_generales!(),
            r#"
        movq %gs:0, %rsp
        addq ${tope_entrada} - 56, %rsp
        movq {pagina}+16(%rip), %rdi
        movq %gs:{cr3_usuario}, %rax
        orq %rdi, %gs:{cr3_usuario}
        movq %rax, %cr3
        popq %rdi
        popq %rax
        jmp 94f
    93:
        "#,
            restaurar_generales!(),
            r#"
        addq $16, %rsp
    94:
        "#
        )
    };
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_blindadas, "ax"
    .balign 4096
    .globl nuvarok_blindadas_inicio
nuvarok_blindadas_inicio:
    .globl nuvarok_blindada_vectores
nuvarok_blindada_vectores:
    .set nuvarok_b, 0
    .rept 256
        .balign 16
        .set nuvarok_con_codigo, 0
        .irp codigo_vec, 8, 10, 11, 12, 13, 14, 17, 21, 29, 30
            .if nuvarok_b == \codigo_vec
                .set nuvarok_con_codigo, 1
            .endif
        .endr
        .if nuvarok_con_codigo == 0
            pushq $0
        .endif
        pushq $nuvarok_b
        .set nuvarok_paranoica, 0
        .irp paranoico_vec, 1, 2, 8, 18
            .if nuvarok_b == \paranoico_vec
                .set nuvarok_paranoica, 1
            .endif
        .endr
        .if nuvarok_paranoica == 1
            jmp nuvarok_blindada_paranoica
        .else
            jmp nuvarok_blindada_comun
        .endif
        .set nuvarok_b, nuvarok_b + 1
    .endr

    /* Interrupciones y excepciones. En la pila: vector, código y el marco del
       procesador. */
    .balign 16
nuvarok_blindada_comun:
    testb $3, 24(%rsp)
    jz 2f
    swapgs
    lfence
    cmpb $0, {pagina}(%rip)
    je nuvarok_blindada_desde_usuario
    /* Tabla del núcleo, y de la pila de entrada a la del hilo. */
    pushq %rax
    movq %gs:{cr3_nucleo}, %rax
    movq %rax, %cr3
    movq %rsp, %rax
    movq %gs:{pila_nucleo}, %rsp
    pushq 56(%rax)
    pushq 48(%rax)
    pushq 40(%rax)
    pushq 32(%rax)
    pushq 24(%rax)
    pushq 16(%rax)
    pushq 8(%rax)
    movq (%rax), %rax
nuvarok_blindada_desde_usuario:
    "#,
    guardar_generales!(),
    r#"
    cld
    cmpb $0, {pagina}+7(%rip)
    je 1f
    clac
1:
    "#,
    barrera_ibrs!(),
    barreras_de_prediccion!(),
    r#"
    jmp 4f
2:
    lfence
    "#,
    guardar_generales!(),
    r#"
    cld
    cmpb $0, {pagina}+7(%rip)
    je 4f
    clac
4:
    movq %rsp, %rdi
    movq %rsp, %rbx
    andq $-16, %rsp
    call {despachar}
    movq %rbx, %rsp
    testb $3, {despl_cs}(%rsp)
    jnz nuvarok_blindada_volver_a_usuario
    "#,
    restaurar_generales!(),
    r#"
    addq $16, %rsp
    iretq

    .balign 16
    .globl nuvarok_blindada_volver_a_usuario
nuvarok_blindada_volver_a_usuario:
    "#,
    dejar_el_nucleo!(),
    r#"
    swapgs
    cmpb $0, {pagina}+6(%rip)
    je 5f
    verw {pagina}+8(%rip)
5:
    iretq

    .balign 16
    .globl nuvarok_blindada_syscall
nuvarok_blindada_syscall:
    swapgs
    movq %rsp, %gs:{rsp_usuario}
    cmpb $0, {pagina}(%rip)
    je 1f
    /* rsp ya está guardado: sirve de registro libre para CR3. */
    movq %gs:{cr3_nucleo}, %rsp
    movq %rsp, %cr3
1:
    movq %gs:{pila_nucleo}, %rsp
    cmpb $0, %gs:{sombra}
    je 2f
    setssbsy
2:
    pushq ${ss_usuario}
    pushq %gs:{rsp_usuario}
    pushq %r11
    pushq ${cs_usuario}
    pushq %rcx
    pushq $0
    pushq ${vector_syscall}
    "#,
    guardar_generales!(),
    r#"
    cld
    "#,
    barrera_ibrs!(),
    barreras_de_prediccion!(),
    r#"
    movq %rsp, %rdi
    movq %rsp, %rbx
    andq $-16, %rsp
    call {atender}
    movq %rbx, %rsp
    testb %al, %al
    jz nuvarok_blindada_volver_a_usuario
    cmpb $0, %gs:{sombra}
    je 3f
    xorl %eax, %eax
    rdsspq %rax
    clrssbsy (%rax)
3:
    "#,
    dejar_el_nucleo!(),
    r#"
    movq 24(%rsp), %rsp
    swapgs
    cmpb $0, {pagina}+6(%rip)
    je 5f
    verw {pagina}+8(%rip)
5:
    sysretq

    /* #DB desde usuario: de la pila IST a la del hilo. Interrupciones
       apagadas; en la pila: vector, código, rip, cs, rflags, rsp, ss. */
    .balign 16
nuvarok_blindada_depuracion_de_usuario:
    swapgs
    lfence
    pushq %rax
    pushq %rcx
    cmpb $0, {pagina}(%rip)
    je 1f
    movq %gs:{cr3_nucleo}, %rax
    movq %rax, %cr3
1:
    cmpb $0, %gs:{sombra}
    je 2f
    xorl %eax, %eax
    rdsspq %rax
    clrssbsy (%rax)
    setssbsy
2:
    movq %rsp, %rax
    movq %gs:{pila_nucleo}, %rsp
    pushq 64(%rax)
    pushq 56(%rax)
    pushq 48(%rax)
    pushq 40(%rax)
    pushq 32(%rax)
    pushq 24(%rax)
    pushq 16(%rax)
    movq (%rax), %rcx
    movq 8(%rax), %rax
    jmp nuvarok_blindada_desde_usuario

    /* Depuración del núcleo, NMI, doble fallo y machine check. Lo que se
       repone al salir: r12 = GS_BASE, r14 = si se cambió, r15 = CR3 de
       usuario (0 si ya estaba el del núcleo), 0(%rsp) de la llamada =
       SPEC_CTRL. */
    .balign 16
nuvarok_blindada_paranoica:
    cmpq $1, (%rsp)
    jne 1f
    testb $3, 24(%rsp)
    jnz nuvarok_blindada_depuracion_de_usuario
1:
    "#,
    guardar_generales!(),
    r#"
    cld
    xorl %r15d, %r15d
    cmpb $0, {pagina}(%rip)
    je 2f
    movq %cr3, %rax
    testl $0x1000, %eax
    jz 2f
    movq %rax, %r15
    andq $~0x1800, %rax
    orq {pagina}+16(%rip), %rax
    movq %rax, %cr3
2:
    movl $0xC0000101, %ecx
    rdmsr
    shlq $32, %rdx
    movl %eax, %eax
    orq %rax, %rdx
    movq %rdx, %r12
    movl ${selector_indice}, %eax
    lsll %eax, %ecx
    leaq {todas}(%rip), %rax
    movq (%rax,%rcx,8), %r13
    xorl %r14d, %r14d
    cmpq %r13, %r12
    je 3f
    movl $1, %r14d
    movl $0xC0000101, %ecx
    movl %r13d, %eax
    movq %r13, %rdx
    shrq $32, %rdx
    wrmsr
3:
    lfence
    cmpb $0, {pagina}+7(%rip)
    je 4f
    clac
4:
    cmpq $2, {despl_vector}(%rsp)
    jne 5f
    subq ${margen_nmi}, %gs:{despl_ist2}
    subq ${margen_sombra_nmi}, %gs:{despl_isst2}
5:
    movq %rsp, %rbx
    andq $-16, %rsp
    subq $16, %rsp
    cmpb $0, {pagina}+1(%rip)
    je 6f
    movl $0x48, %ecx
    rdmsr
    movl %eax, (%rsp)
    orl $1, %eax
    wrmsr
6:
    testb $3, {despl_cs}(%rbx)
    jz 7f
    "#,
    barreras_de_prediccion!(),
    r#"
7:
    movq %rbx, %rdi
    call {despachar_paranoica}
    cmpb $0, {pagina}+1(%rip)
    je 8f
    movl $0x48, %ecx
    movl (%rsp), %eax
    xorl %edx, %edx
    wrmsr
8:
    movq %rbx, %rsp
    cmpq $2, {despl_vector}(%rsp)
    jne 9f
    addq ${margen_nmi}, %gs:{despl_ist2}
    addq ${margen_sombra_nmi}, %gs:{despl_isst2}
9:
    testl %r14d, %r14d
    jz 10f
    movl $0xC0000101, %ecx
    movl %r12d, %eax
    movq %r12, %rdx
    shrq $32, %rdx
    wrmsr
10:
    testq %r15, %r15
    jz 11f
    /* Sin el bit 63: vacía el PCID de usuario, que es lo seguro. */
    movq %r15, %cr3
11:
    "#,
    restaurar_generales!(),
    r#"
    addq $16, %rsp
    testb $3, 8(%rsp)
    jz 12f
    cmpb $0, {pagina}+6(%rip)
    je 12f
    verw {pagina}+8(%rip)
12:
    iretq

    /* Borrado del historial de saltos: la secuencia que Intel publica para
       los procesadores sin BHI_DIS_S (I-061). Usa rax y rcx. */
    .balign 64
nuvarok_blindada_borrar_historial:
    movl $5, %ecx
    call 21f
    jmp 25f
    .balign 64
21:
    call 22f
    ret
    .balign 64
22:
    movl $5, %eax
23:
    jmp 24f
    nop
24:
    subl $1, %eax
    jnz 23b
    subl $1, %ecx
    jnz 21b
    ret
25:
    lfence
    ret

    .balign 4096
    .globl nuvarok_blindadas_fin
nuvarok_blindadas_fin:
    .popsection
    "#,
    pagina = sym PAGINA,
    todas = sym percpu::TODAS,
    despachar = sym idt::despachar_interrupcion,
    despachar_paranoica = sym idt::despachar_paranoica,
    atender = sym llamada_sistema::atender_llamada,
    despl_cs = const DESPL_CS,
    despl_vector = const DESPL_VECTOR,
    spec_ctrl = const percpu::DESPL_SPEC_CTRL,
    cr3_nucleo = const percpu::DESPL_CR3_NUCLEO,
    cr3_usuario = const percpu::DESPL_CR3_USUARIO,
    tope_entrada = const percpu::DESPL_TOPE_ENTRADA,
    rsp_usuario = const percpu::DESPL_RSP_USUARIO,
    pila_nucleo = const percpu::DESPL_PILA_NUCLEO,
    sombra = const percpu::DESPL_PILA_SOMBRA,
    ss_usuario = const SELECTOR_DATOS_USUARIO as u64,
    cs_usuario = const SELECTOR_CODIGO_USUARIO as u64,
    vector_syscall = const VECTOR_LLAMADA_SISTEMA,
    selector_indice = const gdt::SELECTOR_INDICE,
    despl_ist2 = const percpu::DESPL_TSS + gdt::despl_ist(2),
    margen_nmi = const MARGEN_NMI,
    despl_isst2 = const percpu::DESPL_ISST + 2 * 8,
    margen_sombra_nmi = const pila_sombra::MARGEN_SOMBRA_NMI,
    options(att_syntax)
);
