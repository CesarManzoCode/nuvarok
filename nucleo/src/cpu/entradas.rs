//! Entradas de interrupciones y excepciones, escritas en ensamblador.
//!
//! Zona protegida (ver la declaración `cpu`). Esquema (I-008, sección 3):
//!
//! 1. Un trozo de 16 bytes por vector (`nuvarok_cpu_vectores + 16 × vector`).
//!    Si la CPU no empuja código de error, el trozo empuja un 0; después
//!    empuja el número de vector y salta a la entrada común o a la paranoica.
//! 2. **Entrada común:** decide SWAPGS por el CS del marco (RPL 3 = venía de
//!    usuario), `lfence` en los dos caminos (Spectre v1 sobre SWAPGS), guarda
//!    los 15 registros generales formando un `MarcoInterrupcion`, `cld`,
//!    `clac` si hay SMAP, y llama a `idt::despachar_interrupcion` con la pila
//!    alineada a 16. Al volver, sale por `nuvarok_cpu_volver_a_usuario` (que
//!    hace SWAPGS, `verw` si hace falta e IRETQ) o por IRETQ directo si el
//!    marco es del núcleo.
//! 3. **Entrada paranoica** (depuración 1, NMI 2, doble fallo 8, machine check
//!    18): pueden llegar en cualquier instrucción, incluso entre una SWAPGS y
//!    la siguiente, así que el CS del marco no dice nada del estado de GS. Se
//!    lee GS_BASE y se compara con el `DatosCpu` de esta CPU, que se busca en
//!    `percpu::TODAS` con el índice de `TSC_AUX` (leído con `rdtscp`, que no
//!    depende de GS). Si no coinciden, se escribe el del núcleo y al salir se
//!    restaura exactamente el valor que había. Nunca se usa SWAPGS aquí, y
//!    KERNEL_GS_BASE puede no tener el GS del programa: mientras se atiende
//!    por aquí no se tocan las bases del hilo, no se duerme y no se cambia de
//!    hilo ni de marco.
//!
//!    **La depuración que viene de usuario no se atiende aquí** (E-281): sí
//!    necesita todo eso (entregar un aviso, salir del modo huésped, esperar a
//!    un depurador). `nuvarok_cpu_depuracion_de_usuario` hace SWAPGS (con CS de
//!    usuario GS es el del programa), deja la pila IST y la pila sombra de la
//!    IST, pasa el marco del procesador a la pila del núcleo del hilo y sigue
//!    por la entrada común, como cualquier otra excepción de un programa.
//! 4. **NMI anidada:** la CPU bloquea NMI hasta el próximo IRET, pero si dentro
//!    del manejador de NMI ocurre una excepción, su IRET las desbloquea y otra
//!    NMI caería en el mismo tope IST2, pisando el marco de la primera. Por eso
//!    la entrada de NMI baja IST2 en `MARGEN_NMI` mientras atiende y lo sube al
//!    salir: la NMI anidada usa la mitad de abajo de la pila, y una tercera
//!    llegaría a la página de guarda (doble fallo visible, nunca corrupción
//!    silenciosa). Exige que el manejador de NMI use menos de `MARGEN_NMI` de pila.
//!    Con pila sombra del núcleo, lo mismo con la entrada 2 de la tabla ISST:
//!    baja `pila_sombra::MARGEN_SOMBRA_NMI` hasta el segundo testigo de la pila
//!    sombra de NMI, porque el primero está ocupado mientras dura la primera NMI.
//! 5. **Pila sombra (I-022):** las interrupciones y excepciones no necesitan
//!    nada propio: el procesador cambia de pila sombra con `PL0_SSP` (desde
//!    usuario) o con la ISST (IST), guarda cs, rip y el puntero anterior en
//!    las tomadas en el núcleo y los compara en `iretq`. Como toda la entrada
//!    está equilibrada (cada `call` tiene su `ret`), al llegar a `iretq` el
//!    puntero de la pila sombra vuelve a estar en el testigo y el procesador
//!    lo libera.

use core::arch::global_asm;

use super::caracteristicas::{LIMPIAR_CON_VERW, SELECTOR_VERW, SMAP_ACTIVO};
use super::gdt::{self, SELECTOR_CODIGO_USUARIO, SELECTOR_DATOS_USUARIO};
use super::idt;
use super::percpu;
use super::registros::{self, rflags};
use comun::arranque::disposicion::{USUARIO_FIN, USUARIO_INICIO};
use comun::llamadas::RegistrosGenerales;

/// Valor de `MarcoInterrupcion::vector` cuando el marco lo armó `syscall`.
pub const VECTOR_LLAMADA_SISTEMA: u64 = 0x100;

/// Tamaño de cada trozo de entrada en `nuvarok_cpu_vectores`.
pub(super) const TAMANO_TROZO: u64 = 16;

/// Lo que la entrada de NMI baja IST2 mientras atiende (mitad de su pila).
pub(super) const MARGEN_NMI: u64 = 8192;

/// Registros guardados al entrar al núcleo por una interrupción, una
/// excepción o `syscall`. Mismo formato para todas las entradas.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MarcoInterrupcion {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    /// Vector (0..=255), o `VECTOR_LLAMADA_SISTEMA` si vino de `syscall`.
    pub vector: u64,
    /// Código de error de la excepción, o 0.
    pub codigo_error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

// Desplazamientos que usa el ensamblador.
pub(super) const DESPL_VECTOR: usize = core::mem::offset_of!(MarcoInterrupcion, vector);
pub(super) const DESPL_CS: usize = core::mem::offset_of!(MarcoInterrupcion, cs);
const _: () = {
    assert!(DESPL_VECTOR == 15 * 8);
    assert!(DESPL_CS == 18 * 8);
    assert!(size_of::<MarcoInterrupcion>() == 22 * 8);
};

/// Bits de RFLAGS que un programa puede elegir: aritméticos, TF (paso a paso
/// propio), DF e ID. Nunca IF (siempre 1), IOPL (siempre 0), NT, RF, VM, AC,
/// VIF ni VIP.
pub const BANDERAS_USUARIO: u64 =
    rflags::CF | rflags::PF | rflags::AF | rflags::ZF | rflags::SF | rflags::TF | rflags::DF | rflags::OF | rflags::ID;

/// RFLAGS seguras para volver a usuario a partir de las que pide el programa.
#[inline]
pub const fn banderas_seguras(pedidas: u64) -> u64 {
    (pedidas & BANDERAS_USUARIO) | rflags::IF | rflags::RESERVADO_1
}

/// Indica si `direccion` es canónica con 48 bits de dirección virtual.
#[inline]
pub const fn es_canonica(direccion: u64) -> bool {
    (((direccion << 16) as i64) >> 16) as u64 == direccion
}

impl MarcoInterrupcion {
    /// El marco es de código de usuario (RPL 3 en CS).
    #[inline]
    pub fn es_usuario(&self) -> bool {
        self.cs & 3 == 3
    }

    /// El marco lo armó la entrada de `syscall`.
    #[inline]
    pub fn es_llamada_sistema(&self) -> bool {
        self.vector == VECTOR_LLAMADA_SISTEMA
    }

    /// Registros del programa. FS y GS base no están en el marco: los da quien
    /// llama (los tiene `tareas` o están en los MSR).
    pub fn a_registros(&self, fs_base: u64, gs_base: u64) -> RegistrosGenerales {
        RegistrosGenerales {
            rax: self.rax,
            rbx: self.rbx,
            rcx: self.rcx,
            rdx: self.rdx,
            rsi: self.rsi,
            rdi: self.rdi,
            rbp: self.rbp,
            rsp: self.rsp,
            r8: self.r8,
            r9: self.r9,
            r10: self.r10,
            r11: self.r11,
            r12: self.r12,
            r13: self.r13,
            r14: self.r14,
            r15: self.r15,
            rip: self.rip,
            rflags: self.rflags,
            fs_base,
            gs_base,
        }
    }

    /// Pone en el marco los registros de un programa, para volver a usuario
    /// con ellos. Fuerza CS y SS de usuario y RFLAGS seguras
    /// (`banderas_seguras`). FS y GS base no van en el marco: los pone quien
    /// llama en los MSR (FS_BASE y KERNEL_GS_BASE).
    pub fn desde_registros(&mut self, r: &RegistrosGenerales) {
        self.rax = r.rax;
        self.rbx = r.rbx;
        self.rcx = r.rcx;
        self.rdx = r.rdx;
        self.rsi = r.rsi;
        self.rdi = r.rdi;
        self.rbp = r.rbp;
        self.rsp = r.rsp;
        self.r8 = r.r8;
        self.r9 = r.r9;
        self.r10 = r.r10;
        self.r11 = r.r11;
        self.r12 = r.r12;
        self.r13 = r.r13;
        self.r14 = r.r14;
        self.r15 = r.r15;
        self.rip = r.rip;
        self.rflags = banderas_seguras(r.rflags);
        self.cs = u64::from(SELECTOR_CODIGO_USUARIO);
        self.ss = u64::from(SELECTOR_DATOS_USUARIO);
    }

    /// Deja el marco listo para IRETQ a usuario sin que la propia IRETQ pueda
    /// fallar en el núcleo: CS y SS de usuario, RFLAGS seguras, y RIP y RSP
    /// canónicas. Una dirección no canónica (nunca la produce un programa
    /// correcto) se cambia por 0, que nunca está mapeada en usuario, y el
    /// programa recibe un fallo de página en su propio anillo.
    pub fn sanear_para_usuario(&mut self) {
        self.cs = u64::from(SELECTOR_CODIGO_USUARIO);
        self.ss = u64::from(SELECTOR_DATOS_USUARIO);
        self.rflags = banderas_seguras(self.rflags);
        if !es_canonica(self.rip) {
            crate::aviso!("cpu: RIP no canónica {:#x} al volver a usuario; se cambia por 0", self.rip);
            self.rip = 0;
        }
        if !es_canonica(self.rsp) {
            crate::aviso!("cpu: RSP no canónica {:#x} al volver a usuario; se cambia por 0", self.rsp);
            self.rsp = 0;
        }
    }

    /// RIP dentro del espacio de usuario.
    #[inline]
    pub fn rip_de_usuario(&self) -> bool {
        (USUARIO_INICIO..USUARIO_FIN).contains(&self.rip)
    }
}

/// Último paso antes de volver a usuario desde cualquier entrada: deja que
/// `tareas` entregue avisos o cambie de hilo, apaga interrupciones y sanea el
/// marco. `tareas::al_volver_a_usuario` se llama con interrupciones apagadas,
/// puede habilitarlas para trabajar, y debe devolver con ellas apagadas tras
/// revisar otra vez lo pendiente.
pub(super) fn preparar_vuelta_usuario(marco: &mut MarcoInterrupcion) {
    crate::tareas::al_volver_a_usuario(marco);
    registros::deshabilitar_interrupciones();
    marco.sanear_para_usuario();
}

/// Guarda los 15 registros generales (formato de `MarcoInterrupcion`).
macro_rules! guardar_generales {
    () => {
        r#"
        pushq %rax
        pushq %rbx
        pushq %rcx
        pushq %rdx
        pushq %rsi
        pushq %rdi
        pushq %rbp
        pushq %r8
        pushq %r9
        pushq %r10
        pushq %r11
        pushq %r12
        pushq %r13
        pushq %r14
        pushq %r15
        "#
    };
}
pub(super) use guardar_generales;

/// Restaura los 15 registros generales en orden inverso.
macro_rules! restaurar_generales {
    () => {
        r#"
        popq %r15
        popq %r14
        popq %r13
        popq %r12
        popq %r11
        popq %r10
        popq %r9
        popq %r8
        popq %rbp
        popq %rdi
        popq %rsi
        popq %rdx
        popq %rcx
        popq %rbx
        popq %rax
        "#
    };
}
pub(super) use restaurar_generales;

unsafe extern "C" {
    /// Primer trozo de entrada (vector 0); los demás siguen cada 16 bytes.
    pub(super) safe static nuvarok_cpu_vectores: u8;
    /// Salida común a usuario: `rsp` apunta a un `MarcoInterrupcion` completo
    /// de usuario, GS es el del núcleo e IF = 0.
    pub(super) fn nuvarok_cpu_volver_a_usuario() -> !;
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_entradas, "ax"
    .balign 16
    .globl nuvarok_cpu_vectores
nuvarok_cpu_vectores:
    .set nuvarok_v, 0
    .rept 256
        .balign 16
        .set nuvarok_con_codigo, 0
        .irp codigo_vec, 8, 10, 11, 12, 13, 14, 17, 21, 29, 30
            .if nuvarok_v == \codigo_vec
                .set nuvarok_con_codigo, 1
            .endif
        .endr
        .if nuvarok_con_codigo == 0
            pushq $0
        .endif
        pushq $nuvarok_v
        .set nuvarok_paranoica, 0
        .irp paranoico_vec, 1, 2, 8, 18
            .if nuvarok_v == \paranoico_vec
                .set nuvarok_paranoica, 1
            .endif
        .endr
        .if nuvarok_paranoica == 1
            jmp nuvarok_cpu_entrada_paranoica
        .else
            jmp nuvarok_cpu_entrada_comun
        .endif
        .set nuvarok_v, nuvarok_v + 1
    .endr

    .balign 16
nuvarok_cpu_entrada_comun:
    testb $3, 24(%rsp)
    jz 2f
    swapgs
2:
    lfence
nuvarok_cpu_entrada_con_gs:
    "#,
    guardar_generales!(),
    r#"
    cld
    cmpb $0, {smap}(%rip)
    je 3f
    clac
3:
    movq %rsp, %rdi
    movq %rsp, %rbx
    andq $-16, %rsp
    call {despachar}
    movq %rbx, %rsp
    testb $3, {despl_cs}(%rsp)
    jnz nuvarok_cpu_volver_a_usuario
    "#,
    restaurar_generales!(),
    r#"
    addq $16, %rsp
    iretq

    .balign 16
    .globl nuvarok_cpu_volver_a_usuario
nuvarok_cpu_volver_a_usuario:
    "#,
    restaurar_generales!(),
    r#"
    addq $16, %rsp
    swapgs
    cmpb $0, {verw}(%rip)
    je 4f
    verw {selector_verw}(%rip)
4:
    iretq

    /* #DB desde usuario: de la pila IST a la del hilo. Interrupciones
       apagadas; en la pila: vector, código, rip, cs, rflags, rsp, ss. */
    .balign 16
nuvarok_cpu_depuracion_de_usuario:
    swapgs
    lfence
    pushq %rax
    pushq %rcx
    /* Pila sombra: SSP está en el testigo de la IST (desde usuario el
       procesador no guarda nada en ella). Se libera y se toma el del hilo. */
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
    jmp nuvarok_cpu_entrada_con_gs

    .balign 16
nuvarok_cpu_entrada_paranoica:
    cmpq $1, (%rsp)
    jne 1f
    testb $3, 24(%rsp)
    jnz nuvarok_cpu_depuracion_de_usuario
1:
    "#,
    guardar_generales!(),
    r#"
    cld
    movl $0xC0000101, %ecx
    rdmsr
    shlq $32, %rdx
    movl %eax, %eax
    orq %rax, %rdx
    movq %rdx, %r12
    rdtscp
    movl %ecx, %ecx
    leaq {todas}(%rip), %rax
    movq (%rax,%rcx,8), %r13
    xorl %r14d, %r14d
    cmpq %r13, %r12
    je 2f
    movl $1, %r14d
    movl $0xC0000101, %ecx
    movl %r13d, %eax
    movq %r13, %rdx
    shrq $32, %rdx
    wrmsr
2:
    lfence
    cmpb $0, {smap}(%rip)
    je 3f
    clac
3:
    cmpq $2, {despl_vector}(%rsp)
    jne 4f
    subq ${margen_nmi}, %gs:{despl_ist2}
    subq ${margen_sombra_nmi}, %gs:{despl_isst2}
4:
    movq %rsp, %rdi
    movq %rsp, %rbx
    andq $-16, %rsp
    call {despachar_paranoica}
    movq %rbx, %rsp
    cmpq $2, {despl_vector}(%rsp)
    jne 5f
    addq ${margen_nmi}, %gs:{despl_ist2}
    addq ${margen_sombra_nmi}, %gs:{despl_isst2}
5:
    testl %r14d, %r14d
    jz 6f
    movl $0xC0000101, %ecx
    movl %r12d, %eax
    movq %r12, %rdx
    shrq $32, %rdx
    wrmsr
6:
    "#,
    restaurar_generales!(),
    r#"
    addq $16, %rsp
    testb $3, 8(%rsp)
    jz 7f
    cmpb $0, {verw}(%rip)
    je 7f
    verw {selector_verw}(%rip)
7:
    iretq
    .popsection
    "#,
    smap = sym SMAP_ACTIVO,
    verw = sym LIMPIAR_CON_VERW,
    selector_verw = sym SELECTOR_VERW,
    todas = sym percpu::TODAS,
    despachar = sym idt::despachar_interrupcion,
    despachar_paranoica = sym idt::despachar_paranoica,
    despl_cs = const DESPL_CS,
    despl_vector = const DESPL_VECTOR,
    despl_ist2 = const percpu::DESPL_TSS + gdt::despl_ist(2),
    margen_nmi = const MARGEN_NMI,
    despl_isst2 = const percpu::DESPL_ISST + 2 * 8,
    margen_sombra_nmi = const super::pila_sombra::MARGEN_SOMBRA_NMI,
    sombra = const percpu::DESPL_PILA_SOMBRA,
    pila_nucleo = const percpu::DESPL_PILA_NUCLEO,
    options(att_syntax)
);
