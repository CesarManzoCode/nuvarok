//! SVM (AMD-V) en bruto: MSR, CPUID, disposición de la VMCB, códigos de
//! salida, formato de eventos y la entrada y salida del invitado en
//! ensamblador. Todo sale del manual AMD64, volumen 2, capítulo 15 y apéndice
//! B (I-015).

use core::arch::{asm, global_asm};
use core::mem::offset_of;
use core::ptr;

use crate::memoria::{DirFisica, PAGINA_USIZE, fisica_a_virtual};

// --- MSR y CPUID -------------------------------------------------------------------

/// VM_CR: control global de SVM. Bit 4 SVMDIS (el firmware lo apagó), bit 3 LOCK.
pub const MSR_VM_CR: u32 = 0xC001_0114;
/// VM_HSAVE_PA: página física donde VMRUN guarda el estado del anfitrión.
pub const MSR_VM_HSAVE_PA: u32 = 0xC001_0117;
pub const VM_CR_LOCK: u64 = 1 << 3;
pub const VM_CR_SVMDIS: u64 = 1 << 4;

/// CPUID Fn8000_0001 ECX: SVM.
pub const CPUID_SVM: u32 = 1 << 2;
/// Bits de CPUID Fn8000_000A EDX.
pub mod cpuid_svm {
    pub const NP: u32 = 1 << 0;
    pub const SVML: u32 = 1 << 2;
    pub const NRIPS: u32 = 1 << 3;
    pub const VMCB_CLEAN: u32 = 1 << 5;
    pub const FLUSH_BY_ASID: u32 = 1 << 6;
    pub const DECODE_ASSISTS: u32 = 1 << 7;
    pub const PAUSE_FILTER: u32 = 1 << 10;
    pub const AVIC: u32 = 1 << 13;
    pub const VGIF: u32 = 1 << 16;
    pub const V_SPEC_CTRL: u32 = 1 << 20;
    pub const VNMI: u32 = 1 << 25;
}

// --- Disposición de la VMCB (apéndice B) --------------------------------------------

/// Desplazamientos dentro de la página de la VMCB.
pub mod vmcb {
    // Área de control (tabla B-1).
    pub const INTERCEPTA_CR: usize = 0x000;
    pub const INTERCEPTA_DR: usize = 0x004;
    pub const INTERCEPTA_EXCEPCIONES: usize = 0x008;
    pub const INTERCEPTA_3: usize = 0x00C;
    pub const INTERCEPTA_4: usize = 0x010;
    pub const IOPM: usize = 0x040;
    pub const MSRPM: usize = 0x048;
    pub const TSC_OFFSET: usize = 0x050;
    pub const ASID: usize = 0x058;
    pub const TLB_CONTROL: usize = 0x05C;
    /// V_TPR (7:0), V_IRQ (8), V_INTR_PRIO (19:16), V_IGN_TPR (20),
    /// V_INTR_MASKING (24), V_INTR_VECTOR (39:32).
    pub const INTERRUPCION_VIRTUAL: usize = 0x060;
    /// INTERRUPT_SHADOW (0), GUEST_INTERRUPT_MASK (1).
    pub const SOMBRA: usize = 0x068;
    pub const EXITCODE: usize = 0x070;
    pub const EXITINFO1: usize = 0x078;
    pub const EXITINFO2: usize = 0x080;
    pub const EXITINTINFO: usize = 0x088;
    pub const NP_ENABLE: usize = 0x090;
    pub const EVENTINJ: usize = 0x0A8;
    pub const N_CR3: usize = 0x0B0;
    pub const LIMPIEZA: usize = 0x0C0;
    pub const NRIP: usize = 0x0C8;
    /// Byte 0: bytes leídos (bits 3:0); bytes 1..16: la instrucción.
    pub const INSTRUCCION: usize = 0x0D0;

    // Área de estado (tabla B-2, desde 0x400).
    pub const ES: usize = 0x400;
    pub const CS: usize = 0x410;
    pub const SS: usize = 0x420;
    pub const DS: usize = 0x430;
    pub const FS: usize = 0x440;
    pub const GS: usize = 0x450;
    pub const GDTR: usize = 0x460;
    pub const LDTR: usize = 0x470;
    pub const IDTR: usize = 0x480;
    pub const TR: usize = 0x490;
    pub const CPL: usize = 0x4CB;
    pub const EFER: usize = 0x4D0;
    pub const CR4: usize = 0x548;
    pub const CR3: usize = 0x550;
    pub const CR0: usize = 0x558;
    pub const DR7: usize = 0x560;
    pub const DR6: usize = 0x568;
    pub const RFLAGS: usize = 0x570;
    pub const RIP: usize = 0x578;
    pub const RSP: usize = 0x5D8;
    pub const RAX: usize = 0x5F8;
    pub const STAR: usize = 0x600;
    pub const LSTAR: usize = 0x608;
    pub const CSTAR: usize = 0x610;
    pub const SFMASK: usize = 0x618;
    pub const KERNEL_GS_BASE: usize = 0x620;
    pub const SYSENTER_CS: usize = 0x628;
    pub const SYSENTER_ESP: usize = 0x630;
    pub const SYSENTER_EIP: usize = 0x638;
    pub const CR2: usize = 0x640;
    pub const G_PAT: usize = 0x668;
    pub const SPEC_CTRL: usize = 0x6E0;
}

/// Bits del vector de intercepciones 3 (desplazamiento 0x00C).
pub mod intercepta3 {
    pub const INTR: u32 = 1 << 0;
    pub const NMI: u32 = 1 << 1;
    pub const SMI: u32 = 1 << 2;
    pub const INIT: u32 = 1 << 3;
    pub const VINTR: u32 = 1 << 4;
    pub const CR0_SELECTIVO: u32 = 1 << 5;
    pub const LECTURA_TABLAS: u32 = 0xF << 6;
    pub const ESCRITURA_TABLAS: u32 = 0xF << 10;
    pub const RDTSC: u32 = 1 << 14;
    pub const RDPMC: u32 = 1 << 15;
    pub const CPUID: u32 = 1 << 18;
    pub const RSM: u32 = 1 << 19;
    pub const IRET: u32 = 1 << 20;
    pub const INTN: u32 = 1 << 21;
    pub const INVD: u32 = 1 << 22;
    pub const PAUSE: u32 = 1 << 23;
    pub const HLT: u32 = 1 << 24;
    pub const INVLPG: u32 = 1 << 25;
    pub const INVLPGA: u32 = 1 << 26;
    pub const IOIO: u32 = 1 << 27;
    pub const MSR: u32 = 1 << 28;
    pub const CAMBIO_TAREA: u32 = 1 << 29;
    pub const FERR_FREEZE: u32 = 1 << 30;
    pub const APAGADO: u32 = 1 << 31;
}

/// Bits del vector de intercepciones 4 (desplazamiento 0x010).
pub mod intercepta4 {
    pub const VMRUN: u32 = 1 << 0;
    pub const VMMCALL: u32 = 1 << 1;
    pub const VMLOAD: u32 = 1 << 2;
    pub const VMSAVE: u32 = 1 << 3;
    pub const STGI: u32 = 1 << 4;
    pub const CLGI: u32 = 1 << 5;
    pub const SKINIT: u32 = 1 << 6;
    pub const RDTSCP: u32 = 1 << 7;
    pub const WBINVD: u32 = 1 << 9;
    pub const MONITOR: u32 = 1 << 10;
    pub const MWAIT: u32 = 1 << 11;
    pub const XSETBV: u32 = 1 << 13;
}

/// Bits del campo de interrupción virtual (desplazamiento 0x060).
pub mod virtual_intr {
    pub const V_TPR: u64 = 0xF;
    pub const V_IRQ: u64 = 1 << 8;
    pub const V_INTR_PRIO: u64 = 0xF << 16;
    pub const V_IGN_TPR: u64 = 1 << 20;
    pub const V_INTR_MASKING: u64 = 1 << 24;
    pub const V_INTR_VECTOR: u64 = 0xFF << 32;
}

/// Valores de TLB_CONTROL.
pub mod tlb {
    pub const NADA: u8 = 0x00;
    /// Todo el TLB, todos los ASID (al dar la vuelta la numeración de ASID).
    pub const TODO: u8 = 0x01;
    /// Las entradas de este ASID (requiere FlushByAsid).
    pub const ASID: u8 = 0x03;
}

/// Códigos de salida (EXITCODE).
pub mod salida {
    pub const EXCEPCION_0: u64 = 0x40;
    pub const EXCEPCION_DB: u64 = 0x41;
    pub const EXCEPCION_AC: u64 = 0x51;
    pub const EXCEPCION_MC: u64 = 0x52;
    pub const INTR: u64 = 0x60;
    pub const NMI: u64 = 0x61;
    pub const SMI: u64 = 0x62;
    pub const INIT: u64 = 0x63;
    pub const VINTR: u64 = 0x64;
    pub const IRET: u64 = 0x74;
    pub const IOIO: u64 = 0x7B;
    pub const XSETBV: u64 = 0x8D;
    /// Fallo de la tabla de páginas anidada.
    pub const NPF: u64 = 0x400;
    /// Estado del invitado inválido: VMRUN no entró.
    pub const INVALIDO: u64 = u64::MAX;
}

/// Formato de EVENTINJ y EXITINTINFO.
pub mod evento {
    pub const VECTOR: u64 = 0xFF;
    pub const TIPO: u64 = 0x7 << 8;
    pub const TIPO_INTR: u64 = 0 << 8;
    pub const TIPO_NMI: u64 = 2 << 8;
    pub const TIPO_EXCEPCION: u64 = 3 << 8;
    pub const TIPO_SOFTWARE: u64 = 4 << 8;
    /// Lleva código de error.
    pub const EV: u64 = 1 << 11;
    /// Reservados, deben ser cero.
    pub const RESERVADOS: u64 = 0x7FFF_F000;
    pub const VALIDO: u64 = 1 << 31;
    pub const DESPLAZAMIENTO_CODIGO: u32 = 32;
}

/// EXITINFO1 de una salida IOIO.
pub mod ioio {
    pub const ENTRADA: u64 = 1 << 0;
    pub const CADENA: u64 = 1 << 2;
    pub const REPETIDA: u64 = 1 << 3;
    pub const TAMANO_8: u64 = 1 << 4;
    pub const TAMANO_16: u64 = 1 << 5;
    pub const TAMANO_32: u64 = 1 << 6;
    pub const DESPLAZAMIENTO_PUERTO: u32 = 16;
}

/// Código de error de un fallo de la tabla anidada (EXITINFO1).
pub mod npf {
    pub const PRESENTE: u64 = 1 << 0;
    pub const ESCRITURA: u64 = 1 << 1;
    pub const RESERVADO: u64 = 1 << 3;
    pub const EJECUCION: u64 = 1 << 4;
}

/// Atributos de segmento en formato VMCB (12 bits).
pub mod atributos {
    pub const L: u16 = 1 << 9;
    pub const D: u16 = 1 << 10;
}

// --- VMCB ----------------------------------------------------------------------

/// Página de VMCB (4 KiB, alineada, RAM con caché normal). Se accede por el
/// mapa directo; el procesador la lee y escribe durante VMRUN y #VMEXIT en
/// la misma CPU, con el bloque de ensamblador como barrera.
pub struct Vmcb {
    pagina: DirFisica,
}

impl Vmcb {
    /// Toma una página ya reservada y puesta a cero.
    pub fn desde_pagina(pagina: DirFisica) -> Vmcb {
        Vmcb { pagina }
    }

    pub fn fisica(&self) -> DirFisica {
        self.pagina
    }

    fn puntero(&self, desplazamiento: usize, tamano: usize) -> *mut u8 {
        assert!(
            desplazamiento + tamano <= PAGINA_USIZE && desplazamiento % tamano == 0,
            "virtualizacion: acceso a la VMCB fuera de la página o desalineado ({desplazamiento:#x})"
        );
        // SEGURIDAD: `desplazamiento + tamano` cabe en la página (comprobado).
        unsafe { fisica_a_virtual(self.pagina).add(desplazamiento) }
    }

    pub fn leer64(&self, desplazamiento: usize) -> u64 {
        // SEGURIDAD: puntero alineado dentro de la página propia de la VMCB.
        unsafe { ptr::read_volatile(self.puntero(desplazamiento, 8).cast::<u64>()) }
    }

    pub fn escribir64(&mut self, desplazamiento: usize, valor: u64) {
        // SEGURIDAD: igual que en `leer64`; `&mut self` da acceso exclusivo.
        unsafe { ptr::write_volatile(self.puntero(desplazamiento, 8).cast::<u64>(), valor) }
    }

    pub fn leer32(&self, desplazamiento: usize) -> u32 {
        // SEGURIDAD: igual que en `leer64`.
        unsafe { ptr::read_volatile(self.puntero(desplazamiento, 4).cast::<u32>()) }
    }

    pub fn escribir32(&mut self, desplazamiento: usize, valor: u32) {
        // SEGURIDAD: igual que en `escribir64`.
        unsafe { ptr::write_volatile(self.puntero(desplazamiento, 4).cast::<u32>(), valor) }
    }

    pub fn leer16(&self, desplazamiento: usize) -> u16 {
        // SEGURIDAD: igual que en `leer64`.
        unsafe { ptr::read_volatile(self.puntero(desplazamiento, 2).cast::<u16>()) }
    }

    pub fn escribir16(&mut self, desplazamiento: usize, valor: u16) {
        // SEGURIDAD: igual que en `escribir64`.
        unsafe { ptr::write_volatile(self.puntero(desplazamiento, 2).cast::<u16>(), valor) }
    }

    pub fn leer8(&self, desplazamiento: usize) -> u8 {
        // SEGURIDAD: igual que en `leer64`.
        unsafe { ptr::read_volatile(self.puntero(desplazamiento, 1)) }
    }

    pub fn escribir8(&mut self, desplazamiento: usize, valor: u8) {
        // SEGURIDAD: igual que en `escribir64`.
        unsafe { ptr::write_volatile(self.puntero(desplazamiento, 1), valor) }
    }

    /// Pone o quita bits de un campo de 32 bits.
    pub fn cambiar32(&mut self, desplazamiento: usize, quitar: u32, poner: u32) {
        let valor = (self.leer32(desplazamiento) & !quitar) | poner;
        self.escribir32(desplazamiento, valor);
    }

    /// Pone o quita bits de un campo de 64 bits.
    pub fn cambiar64(&mut self, desplazamiento: usize, quitar: u64, poner: u64) {
        let valor = (self.leer64(desplazamiento) & !quitar) | poner;
        self.escribir64(desplazamiento, valor);
    }

    /// Lo que dejó la decodificación asistida: cantidad de bytes leídos
    /// (0..=15) y los bytes de la instrucción.
    pub fn instruccion(&self) -> (usize, [u8; 16]) {
        let cantidad = usize::from(self.leer8(vmcb::INSTRUCCION) & 0xF).min(15);
        let mut instruccion = [0u8; 16];
        for (i, byte) in instruccion.iter_mut().take(15).enumerate() {
            *byte = self.leer8(vmcb::INSTRUCCION + 1 + i);
        }
        (cantidad, instruccion)
    }
}

// --- GIF --------------------------------------------------------------------------

/// Apaga GIF: interrupciones, NMI, SMI e INIT quedan pendientes.
///
/// # Seguridad
/// EFER.SVME activo en esta CPU; quien llama vuelve a encender GIF con `stgi`
/// sin dormir ni cambiar de hilo entre medio.
#[inline]
pub unsafe fn clgi() {
    // SEGURIDAD: CLGI (0F 01 DD) solo cambia GIF; SVME activo por contrato.
    unsafe { asm!(".byte 0x0f, 0x01, 0xdd", options(nomem, nostack, preserves_flags)) };
}

/// Enciende GIF: se entregan los eventos pendientes.
///
/// # Seguridad
/// EFER.SVME activo en esta CPU y el estado del anfitrión ya restaurado.
#[inline]
pub unsafe fn stgi() {
    // SEGURIDAD: STGI (0F 01 DC) solo cambia GIF; SVME activo por contrato.
    unsafe { asm!(".byte 0x0f, 0x01, 0xdc", options(nomem, nostack, preserves_flags)) };
}

/// Lee DR6 y DR7 del anfitrión.
#[inline]
pub fn leer_depuracion() -> (u64, u64) {
    let dr6: u64;
    let dr7: u64;
    // SEGURIDAD: leer registros de depuración en anillo 0 no tiene efectos.
    unsafe {
        asm!("mov {}, dr6", out(reg) dr6, options(nomem, nostack, preserves_flags));
        asm!("mov {}, dr7", out(reg) dr7, options(nomem, nostack, preserves_flags));
    }
    (dr6, dr7)
}

/// Restaura DR6 y DR7 del anfitrión (#VMEXIT apaga los puntos de DR7).
///
/// # Seguridad
/// Los valores son los que tenía esta CPU antes de VMRUN.
#[inline]
pub unsafe fn restaurar_depuracion(dr6: u64, dr7: u64) {
    // SEGURIDAD: valores válidos leídos de esta misma CPU.
    unsafe {
        asm!("mov dr6, {}", in(reg) dr6, options(nomem, nostack, preserves_flags));
        asm!("mov dr7, {}", in(reg) dr7, options(nomem, nostack, preserves_flags));
    }
}

/// Entrega al manejador de machine check del anfitrión una #MC que ocurrió en
/// el invitado (la salida la intercepta y no se vuelve a entregar sola).
///
/// # Seguridad
/// Estado del anfitrión completo (GS, TR, IDT) y GIF encendido.
#[inline]
pub unsafe fn entregar_machine_check() {
    // SEGURIDAD: `int 18` entra por la puerta del vector 18 (pila IST3), igual
    // que una #MC del hardware desde el núcleo, sin código de error.
    unsafe { asm!("int 18") };
}

// --- Entrada y salida del invitado (zona protegida) -------------------------------

/// Registros generales del invitado que VMRUN no carga ni guarda (RAX, RSP,
/// RIP y RFLAGS viven en la VMCB). El ensamblador usa estos desplazamientos.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RegistrosAsm {
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
}

unsafe extern "C" {
    /// Corre el invitado hasta el próximo #VMEXIT.
    ///
    /// Con GIF = 0 e IF = 0 al llamar. Guarda con VMSAVE el estado oculto del
    /// anfitrión (FS, GS, TR, LDTR, KERNEL_GS_BASE, STAR, LSTAR, CSTAR,
    /// SFMASK, SYSENTER) en `vmcb_anfitrion`, carga el del invitado con
    /// VMLOAD, carga los registros de `registros`, habilita IF (los eventos
    /// siguen retenidos por GIF hasta VMRUN) y ejecuta VMRUN. Al salir guarda
    /// los registros del invitado, los borra de la CPU, hace VMSAVE del
    /// invitado y VMLOAD del anfitrión, apaga IF y llena el RSB con entradas
    /// inofensivas. Vuelve con GIF = 0 e IF = 0.
    fn nuvarok_svm_correr(vmcb_invitado: u64, vmcb_anfitrion: u64, registros: *mut RegistrosAsm);
}

/// Corre el invitado de `vmcb_invitado` hasta el próximo #VMEXIT.
///
/// # Seguridad
/// GIF = 0 e IF = 0; EFER.SVME activo y VM_HSAVE_PA puesto en esta CPU;
/// las dos VMCB son páginas válidas; la del invitado tiene un estado que el
/// núcleo armó (intercepciones obligatorias, tablas anidadas, ASID). Nada
/// del núcleo usa GS ni FS entre `clgi` y esta llamada.
#[inline]
pub unsafe fn correr(vmcb_invitado: DirFisica, vmcb_anfitrion: DirFisica, registros: &mut RegistrosAsm) {
    // La pila sombra del núcleo se apaga mientras corre el invitado: el
    // llenado del RSB de la salida deja llamadas sin retorno, y así VMRUN
    // nunca ve S_CET encendido (I-022). IF = 0 aquí, como exige.
    // SEGURIDAD: condiciones garantizadas por quien llama.
    crate::cpu::pila_sombra::sin_pila_sombra(|| unsafe {
        nuvarok_svm_correr(vmcb_invitado.0, vmcb_anfitrion.0, registros)
    });
}

// Zona protegida «entrada-salida-invitado» (declaración `virtualizacion`):
// cualquier cambio aquí revisa el orden VMSAVE/VMLOAD, IF/GIF y el borrado de
// registros del invitado.
global_asm!(
    r#"
    .pushsection .text.nuvarok_svm, "ax"
    .balign 16
    .globl nuvarok_svm_correr
    .type nuvarok_svm_correr, @function
nuvarok_svm_correr:
    pushq %rbp
    pushq %rbx
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    pushq %rdx
    pushq %rdi
    pushq %rsi
    /* [rsp] = VMCB del anfitrión, [rsp+8] = VMCB del invitado, [rsp+16] = registros */

    movq %rsi, %rax
    .byte 0x0f, 0x01, 0xdb              /* VMSAVE: estado oculto del anfitrión */
    movq 8(%rsp), %rax
    .byte 0x0f, 0x01, 0xda              /* VMLOAD: estado oculto del invitado */

    movq 16(%rsp), %rax
    movq {rbx}(%rax), %rbx
    movq {rcx}(%rax), %rcx
    movq {rdx}(%rax), %rdx
    movq {rsi}(%rax), %rsi
    movq {rdi}(%rax), %rdi
    movq {rbp}(%rax), %rbp
    movq {r8}(%rax), %r8
    movq {r9}(%rax), %r9
    movq {r10}(%rax), %r10
    movq {r11}(%rax), %r11
    movq {r12}(%rax), %r12
    movq {r13}(%rax), %r13
    movq {r14}(%rax), %r14
    movq {r15}(%rax), %r15
    movq 8(%rsp), %rax

    /* IF = 1: VMRUN la guarda y, con V_INTR_MASKING, las interrupciones
       físicas del anfitrión sacan al invitado. GIF = 0 las retiene hasta VMRUN. */
    sti
    .byte 0x0f, 0x01, 0xd8              /* VMRUN */

    /* #VMEXIT: GIF = 0, rax = VMCB del invitado, rsp del anfitrión. */
    movq 16(%rsp), %rax
    movq %rbx, {rbx}(%rax)
    movq %rcx, {rcx}(%rax)
    movq %rdx, {rdx}(%rax)
    movq %rsi, {rsi}(%rax)
    movq %rdi, {rdi}(%rax)
    movq %rbp, {rbp}(%rax)
    movq %r8, {r8}(%rax)
    movq %r9, {r9}(%rax)
    movq %r10, {r10}(%rax)
    movq %r11, {r11}(%rax)
    movq %r12, {r12}(%rax)
    movq %r13, {r13}(%rax)
    movq %r14, {r14}(%rax)
    movq %r15, {r15}(%rax)

    /* Ningún valor del invitado queda en un registro del anfitrión. */
    xorl %ebx, %ebx
    xorl %ecx, %ecx
    xorl %edx, %edx
    xorl %esi, %esi
    xorl %edi, %edi
    xorl %ebp, %ebp
    xorl %r8d, %r8d
    xorl %r9d, %r9d
    xorl %r10d, %r10d
    xorl %r11d, %r11d
    xorl %r12d, %r12d
    xorl %r13d, %r13d
    xorl %r14d, %r14d
    xorl %r15d, %r15d

    movq 8(%rsp), %rax
    .byte 0x0f, 0x01, 0xdb              /* VMSAVE: estado oculto del invitado */
    movq (%rsp), %rax
    .byte 0x0f, 0x01, 0xda              /* VMLOAD: estado oculto del anfitrión */
    cli

    /* Llena el RSB con 32 retornos que caen en trampas de especulación, para
       que ninguna predicción de retorno sembrada por el invitado sobreviva. */
    movl $16, %ecx
.Lnuvarok_svm_rsb_par:
    call .Lnuvarok_svm_rsb_primero
.Lnuvarok_svm_rsb_trampa1:
    pause
    lfence
    jmp .Lnuvarok_svm_rsb_trampa1
.Lnuvarok_svm_rsb_primero:
    call .Lnuvarok_svm_rsb_segundo
.Lnuvarok_svm_rsb_trampa2:
    pause
    lfence
    jmp .Lnuvarok_svm_rsb_trampa2
.Lnuvarok_svm_rsb_segundo:
    decl %ecx
    jnz .Lnuvarok_svm_rsb_par
    addq $256, %rsp
    lfence
    xorl %eax, %eax

    addq $24, %rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbx
    popq %rbp
    ret
    .size nuvarok_svm_correr, . - nuvarok_svm_correr
    .popsection
    "#,
    rbx = const offset_of!(RegistrosAsm, rbx),
    rcx = const offset_of!(RegistrosAsm, rcx),
    rdx = const offset_of!(RegistrosAsm, rdx),
    rsi = const offset_of!(RegistrosAsm, rsi),
    rdi = const offset_of!(RegistrosAsm, rdi),
    rbp = const offset_of!(RegistrosAsm, rbp),
    r8 = const offset_of!(RegistrosAsm, r8),
    r9 = const offset_of!(RegistrosAsm, r9),
    r10 = const offset_of!(RegistrosAsm, r10),
    r11 = const offset_of!(RegistrosAsm, r11),
    r12 = const offset_of!(RegistrosAsm, r12),
    r13 = const offset_of!(RegistrosAsm, r13),
    r14 = const offset_of!(RegistrosAsm, r14),
    r15 = const offset_of!(RegistrosAsm, r15),
    options(att_syntax)
);
