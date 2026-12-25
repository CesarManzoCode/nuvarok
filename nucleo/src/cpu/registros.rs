//! Acceso directo a los registros y a las instrucciones privilegiadas del
//! procesador x86_64: MSR, registros de control, XCR0, CPUID, TSC, puertos de
//! E/S, banderas e interrupciones, y las instrucciones sueltas que usa el
//! núcleo (`hlt`, `pause`, `invlpg`, `invpcid`, `wbinvd`, `stac`, `clac`).
//!
//! Lo que puede romper la memoria o el control del procesador es `unsafe` y
//! dice en `# Seguridad` lo que exige; lo que solo lee o no tiene efectos
//! peligrosos es seguro. Datos de I-008, secciones 4 a 7.

use core::arch::asm;

/// Números de MSR que usa el núcleo.
pub mod msr {
    pub const APIC_BASE: u32 = 0x1B;
    pub const SPEC_CTRL: u32 = 0x48;
    pub const PRED_CMD: u32 = 0x49;
    pub const PAT: u32 = 0x277;
    /// AMD: opciones de la unidad de carga y escritura.
    pub const LS_CFG: u32 = 0xC001_1020;
    /// Intel: de qué ataques está libre el procesador y qué controles tiene.
    pub const ARCH_CAPABILITIES: u32 = 0x10A;
    /// Intel: apagar la memoria transaccional (bit 0) y esconderla (bit 1).
    pub const TSX_CTRL: u32 = 0x122;
    /// Intel: opciones que agregó el microcódigo (SRBDS y GDS).
    pub const MCU_OPT_CTRL: u32 = 0x123;
    pub const MISC_ENABLE: u32 = 0x1A0;
    pub const XSS: u32 = 0xDA0;
    /// Control de CET de usuario (bit 0 = pila sombra, bit 1 = WRSS).
    pub const U_CET: u32 = 0x6A0;
    /// Control de CET del núcleo (mismos bits).
    pub const S_CET: u32 = 0x6A2;
    /// Puntero de la pila sombra que se carga al entrar al anillo 0 desde
    /// usuario (apunta al testigo del supervisor de la pila sombra del hilo).
    pub const PL0_SSP: u32 = 0x6A4;
    /// Puntero de la pila sombra de usuario (lo guarda el procesador al
    /// entrar al núcleo y lo carga al volver).
    pub const PL3_SSP: u32 = 0x6A7;
    /// Dirección de la tabla de pilas sombra de las IST (8 entradas, la 0 sin uso).
    pub const ISST_ADDR: u32 = 0x6A8;
    pub const EFER: u32 = 0xC000_0080;
    pub const STAR: u32 = 0xC000_0081;
    pub const LSTAR: u32 = 0xC000_0082;
    pub const CSTAR: u32 = 0xC000_0083;
    pub const SFMASK: u32 = 0xC000_0084;
    pub const FS_BASE: u32 = 0xC000_0100;
    pub const GS_BASE: u32 = 0xC000_0101;
    pub const KERNEL_GS_BASE: u32 = 0xC000_0102;
    pub const TSC_AUX: u32 = 0xC000_0103;
    /// MPERF de AMD (frecuencia P0) y APERF (frecuencia real), solo lectura.
    pub const MPERF: u32 = 0xC000_00E7;
    pub const APERF: u32 = 0xC000_00E8;
    /// Los mismos en su lugar arquitectural, el único que tiene Intel.
    pub const MPERF_ARQUITECTURAL: u32 = 0xE7;
    pub const APERF_ARQUITECTURAL: u32 = 0xE8;
    /// Configuración de decodificación de AMD; bit 1 = LFENCE serializante.
    pub const DE_CFG: u32 = 0xC001_1029;
    /// Registros del APIC en modo x2APIC: `X2APIC_BASE + (desplazamiento >> 4)`.
    pub const X2APIC_BASE: u32 = 0x800;
}

/// Bits de EFER.
pub mod efer {
    pub const SCE: u64 = 1 << 0;
    pub const LME: u64 = 1 << 8;
    pub const LMA: u64 = 1 << 10;
    pub const NXE: u64 = 1 << 11;
    pub const SVME: u64 = 1 << 12;
    /// IBRS automático de AMD (Zen 4 en adelante).
    pub const AIBRSE: u64 = 1 << 21;
}

/// Bits de CR0.
pub mod cr0 {
    pub const PE: u64 = 1 << 0;
    pub const MP: u64 = 1 << 1;
    pub const EM: u64 = 1 << 2;
    pub const TS: u64 = 1 << 3;
    pub const NE: u64 = 1 << 5;
    pub const WP: u64 = 1 << 16;
    pub const AM: u64 = 1 << 18;
    pub const PG: u64 = 1 << 31;
}

/// Bits de CR4.
pub mod cr4 {
    pub const PAE: u64 = 1 << 5;
    /// Machine check habilitado (sin él, un machine check apaga el procesador).
    pub const MCE: u64 = 1 << 6;
    pub const PGE: u64 = 1 << 7;
    pub const OSFXSR: u64 = 1 << 9;
    pub const OSXMMEXCPT: u64 = 1 << 10;
    pub const UMIP: u64 = 1 << 11;
    /// Operación VMX habilitada (Intel VT-x).
    pub const VMXE: u64 = 1 << 13;
    pub const FSGSBASE: u64 = 1 << 16;
    pub const PCIDE: u64 = 1 << 17;
    pub const OSXSAVE: u64 = 1 << 18;
    pub const SMEP: u64 = 1 << 20;
    pub const SMAP: u64 = 1 << 21;
    pub const PKE: u64 = 1 << 22;
    /// Tecnología de control de flujo (CET): permite pilas sombra. Exige CR0.WP.
    pub const CET: u64 = 1 << 23;
}

/// Bits de RFLAGS.
pub mod rflags {
    pub const CF: u64 = 1 << 0;
    /// Bit 1: reservado, siempre 1.
    pub const RESERVADO_1: u64 = 1 << 1;
    pub const PF: u64 = 1 << 2;
    pub const AF: u64 = 1 << 4;
    pub const ZF: u64 = 1 << 6;
    pub const SF: u64 = 1 << 7;
    pub const TF: u64 = 1 << 8;
    pub const IF: u64 = 1 << 9;
    pub const DF: u64 = 1 << 10;
    pub const OF: u64 = 1 << 11;
    pub const IOPL: u64 = 3 << 12;
    pub const NT: u64 = 1 << 14;
    pub const RF: u64 = 1 << 16;
    pub const VM: u64 = 1 << 17;
    pub const AC: u64 = 1 << 18;
    pub const VIF: u64 = 1 << 19;
    pub const VIP: u64 = 1 << 20;
    pub const ID: u64 = 1 << 21;
}

// --- MSR ------------------------------------------------------------------------

/// Lee un MSR. Leer no tiene efectos; un MSR que no existe produce #GP, que
/// llega a `fallos` con el marco completo.
#[inline]
pub fn leer_msr(msr: u32) -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: `rdmsr` solo lee; el núcleo corre en anillo 0.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") bajo, out("edx") alto, options(nomem, nostack, preserves_flags));
    }
    (u64::from(alto) << 32) | u64::from(bajo)
}

/// Escribe un MSR.
///
/// # Seguridad
/// Un MSR cambia el comportamiento del procesador (segmentos, entradas al
/// núcleo, caché, protecciones). Quien llama debe saber que el valor es válido
/// para ese MSR y que no rompe ninguna invariante del núcleo.
#[inline]
pub unsafe fn escribir_msr(msr: u32, valor: u64) {
    // SEGURIDAD: la validez del valor la garantiza quien llama.
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") valor as u32,
            in("edx") (valor >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }
}

// --- CPUID ----------------------------------------------------------------------

/// Resultado de `cpuid`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cpuid {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
}

/// Ejecuta CPUID con la hoja y subhoja dadas.
#[inline]
pub fn cpuid(hoja: u32, subhoja: u32) -> Cpuid {
    let eax: u32;
    let ebx: u64;
    let ecx: u32;
    let edx: u32;
    // SEGURIDAD: CPUID solo lee. LLVM reserva rbx, así que se guarda en otro
    // registro y se restaura con `xchg`.
    unsafe {
        asm!(
            "mov {guardado}, rbx",
            "cpuid",
            "xchg {guardado}, rbx",
            guardado = out(reg) ebx,
            inout("eax") hoja => eax,
            inout("ecx") subhoja => ecx,
            out("edx") edx,
            options(nomem, nostack, preserves_flags)
        );
    }
    Cpuid { eax, ebx: ebx as u32, ecx, edx }
}

// --- Registros de control -------------------------------------------------------

#[inline]
pub fn leer_cr0() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR0 no tiene efectos.
    unsafe { asm!("mov {}, cr0", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// CR0 controla la paginación, la protección y la FPU: el valor debe mantener
/// PE, PG y WP, y ser coherente con el resto del estado.
#[inline]
pub unsafe fn escribir_cr0(valor: u64) {
    // SEGURIDAD: la coherencia la garantiza quien llama.
    unsafe { asm!("mov cr0, {}", in(reg) valor, options(nostack, preserves_flags)) };
}

/// CR2: dirección del último fallo de página.
#[inline]
pub fn leer_cr2() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR2 no tiene efectos.
    unsafe { asm!("mov {}, cr2", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

#[inline]
pub fn leer_cr3() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR3 no tiene efectos.
    unsafe { asm!("mov {}, cr3", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// El valor debe apuntar a una tabla de páginas completa que mapee el núcleo
/// (código, pila actual y todo lo que se use después) igual que la actual.
#[inline]
pub unsafe fn escribir_cr3(valor: u64) {
    // SEGURIDAD: la validez de la tabla la garantiza quien llama.
    unsafe { asm!("mov cr3, {}", in(reg) valor, options(nostack, preserves_flags)) };
}

#[inline]
pub fn leer_cr4() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR4 no tiene efectos.
    unsafe { asm!("mov {}, cr4", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// CR4 activa protecciones y extensiones: solo se ponen bits que la CPU
/// anuncia por CPUID, y no se quitan protecciones de las que depende el núcleo.
#[inline]
pub unsafe fn escribir_cr4(valor: u64) {
    // SEGURIDAD: la validez de los bits la garantiza quien llama.
    unsafe { asm!("mov cr4, {}", in(reg) valor, options(nostack, preserves_flags)) };
}

/// CR8: prioridad de tareas del APIC local (bits 3:0 = TPR 7:4).
#[inline]
pub fn leer_cr8() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR8 no tiene efectos.
    unsafe { asm!("mov {}, cr8", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// Subir la prioridad bloquea interrupciones de clases menores: quien llama
/// debe restaurarla.
#[inline]
pub unsafe fn escribir_cr8(valor: u64) {
    // SEGURIDAD: quien llama restaura la prioridad.
    unsafe { asm!("mov cr8, {}", in(reg) valor, options(nomem, nostack, preserves_flags)) };
}

// --- Base de FS ---------------------------------------------------------------------

/// Base de FS cargada, con `rdfsbase` si `cpu` lo habilitó: cuesta mucho menos
/// que leer el MSR y se hace en cada vuelta del huésped.
#[inline]
pub fn leer_base_fs() -> u64 {
    if !super::caracteristicas::caracteristicas().fsgsbase {
        return leer_msr(msr::FS_BASE);
    }
    let valor: u64;
    // SEGURIDAD: con FSGSBASE, todas las CPU tienen CR4.FSGSBASE puesto; solo
    // copia la base a un registro.
    unsafe { asm!("rdfsbase {}", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// Carga la base de FS, con `wrfsbase` si `cpu` lo habilitó.
///
/// # Seguridad
/// `valor` canónico (si no, #GP). El núcleo no usa FS: solo cambia lo que ve el
/// programa del hilo actual.
#[inline]
pub unsafe fn escribir_base_fs(valor: u64) {
    if super::caracteristicas::caracteristicas().fsgsbase {
        // SEGURIDAD: CR4.FSGSBASE puesto (ver `leer_base_fs`); lo demás lo
        // garantiza quien llama.
        unsafe { asm!("wrfsbase {}", in(reg) valor, options(nomem, nostack, preserves_flags)) };
    } else {
        // SEGURIDAD: lo garantiza quien llama.
        unsafe { escribir_msr(msr::FS_BASE, valor) };
    }
}

// --- XCR0 -------------------------------------------------------------------------

/// Lee XCR0.
///
/// # Seguridad
/// Requiere CR4.OSXSAVE = 1; si no, `xgetbv` produce #UD.
#[inline]
pub unsafe fn leer_xcr0() -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: OSXSAVE activo lo garantiza quien llama.
    unsafe {
        asm!("xgetbv", in("ecx") 0u32, out("eax") bajo, out("edx") alto, options(nomem, nostack, preserves_flags));
    }
    (u64::from(alto) << 32) | u64::from(bajo)
}

/// Escribe XCR0.
///
/// # Seguridad
/// Requiere CR4.OSXSAVE = 1, el bit 0 puesto y solo componentes que CPUID 0xD
/// anuncia; cambiarlo con estado vectorial vivo de un hilo lo corrompe.
#[inline]
pub unsafe fn escribir_xcr0(valor: u64) {
    // SEGURIDAD: las condiciones las garantiza quien llama.
    unsafe {
        asm!(
            "xsetbv",
            in("ecx") 0u32,
            in("eax") valor as u32,
            in("edx") (valor >> 32) as u32,
            options(nomem, nostack, preserves_flags)
        );
    }
}

// --- TSC --------------------------------------------------------------------------

/// Lee el TSC de forma ordenada: `lfence` antes impide que la lectura se
/// adelante a las instrucciones anteriores.
#[inline]
pub fn leer_tsc() -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: `lfence` y `rdtsc` no tienen efectos sobre la memoria.
    unsafe {
        asm!("lfence", "rdtsc", out("eax") bajo, out("edx") alto, options(nomem, nostack, preserves_flags));
    }
    (u64::from(alto) << 32) | u64::from(bajo)
}

/// Lee el TSC sin ordenar (más barato; para medir intervalos gruesos).
#[inline]
pub fn leer_tsc_sin_orden() -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: `rdtsc` no tiene efectos.
    unsafe { asm!("rdtsc", out("eax") bajo, out("edx") alto, options(nomem, nostack, preserves_flags)) };
    (u64::from(alto) << 32) | u64::from(bajo)
}

/// Lee el TSC con `rdtscp`, que espera a las instrucciones anteriores, y
/// devuelve también `TSC_AUX` (el núcleo guarda ahí el índice de la CPU).
/// `lfence` después impide que lo siguiente se adelante.
/// Solo si `Caracteristicas::rdtscp`: sin él la instrucción da #UD.
#[inline]
pub fn leer_tscp() -> (u64, u32) {
    let bajo: u32;
    let alto: u32;
    let auxiliar: u32;
    // SEGURIDAD: `rdtscp` y `lfence` no tienen efectos.
    unsafe {
        asm!(
            "rdtscp",
            "lfence",
            out("eax") bajo,
            out("edx") alto,
            out("ecx") auxiliar,
            options(nomem, nostack, preserves_flags)
        );
    }
    ((u64::from(alto) << 32) | u64::from(bajo), auxiliar)
}

// --- Puertos de E/S ---------------------------------------------------------------

/// # Seguridad
/// Leer un puerto puede tener efectos en el aparato (borrar un estado, avanzar
/// una cola). Quien llama debe ser el dueño del aparato.
#[inline]
pub unsafe fn entrada_puerto_8(puerto: u16) -> u8 {
    let valor: u8;
    // SEGURIDAD: los efectos sobre el aparato los asume quien llama.
    unsafe { asm!("in al, dx", in("dx") puerto, out("al") valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// Igual que `entrada_puerto_8`.
#[inline]
pub unsafe fn entrada_puerto_16(puerto: u16) -> u16 {
    let valor: u16;
    // SEGURIDAD: los efectos sobre el aparato los asume quien llama.
    unsafe { asm!("in ax, dx", in("dx") puerto, out("ax") valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// Igual que `entrada_puerto_8`.
#[inline]
pub unsafe fn entrada_puerto_32(puerto: u16) -> u32 {
    let valor: u32;
    // SEGURIDAD: los efectos sobre el aparato los asume quien llama.
    unsafe { asm!("in eax, dx", in("dx") puerto, out("eax") valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// # Seguridad
/// Escribir un puerto controla un aparato (puede hacer DMA o reiniciar la
/// máquina). Quien llama debe ser el dueño del aparato.
#[inline]
pub unsafe fn salida_puerto_8(puerto: u16, valor: u8) {
    // SEGURIDAD: los efectos sobre el aparato los asume quien llama.
    unsafe { asm!("out dx, al", in("dx") puerto, in("al") valor, options(nomem, nostack, preserves_flags)) };
}

/// # Seguridad
/// Igual que `salida_puerto_8`.
#[inline]
pub unsafe fn salida_puerto_16(puerto: u16, valor: u16) {
    // SEGURIDAD: los efectos sobre el aparato los asume quien llama.
    unsafe { asm!("out dx, ax", in("dx") puerto, in("ax") valor, options(nomem, nostack, preserves_flags)) };
}

/// # Seguridad
/// Igual que `salida_puerto_8`.
#[inline]
pub unsafe fn salida_puerto_32(puerto: u16, valor: u32) {
    // SEGURIDAD: los efectos sobre el aparato los asume quien llama.
    unsafe { asm!("out dx, eax", in("dx") puerto, in("eax") valor, options(nomem, nostack, preserves_flags)) };
}

// --- Banderas e interrupciones ------------------------------------------------------

#[inline]
pub fn leer_rflags() -> u64 {
    let valor: u64;
    // SEGURIDAD: `pushfq`/`pop` solo usan la pila propia (sin zona roja en el
    // núcleo) y no cambian las banderas.
    unsafe { asm!("pushfq", "pop {}", out(reg) valor, options(nomem, preserves_flags)) };
    valor
}

/// Indica si las interrupciones están habilitadas en esta CPU.
#[inline]
pub fn interrupciones_habilitadas() -> bool {
    leer_rflags() & rflags::IF != 0
}

/// Apaga las interrupciones en esta CPU.
#[inline]
pub fn deshabilitar_interrupciones() {
    // SEGURIDAD: apagar interrupciones nunca rompe una invariante; `cli` es
    // también una barrera para el compilador (sin `nomem`).
    unsafe { asm!("cli", options(nostack, preserves_flags)) };
}

/// Habilita las interrupciones en esta CPU.
///
/// # Seguridad
/// No debe haber ningún `Candado` tomado en esta CPU ni ninguna sección que
/// dependa de tener las interrupciones apagadas; para restaurar un estado
/// anterior se usa `restaurar_interrupciones`.
#[inline]
pub unsafe fn habilitar_interrupciones() {
    // SEGURIDAD: la ausencia de secciones con interrupciones apagadas la
    // garantiza quien llama.
    unsafe { asm!("sti", options(nostack, preserves_flags)) };
}

/// Estado de las interrupciones antes de `apagar_interrupciones`. Solo se
/// obtiene de esa función, así que restaurarlo nunca habilita interrupciones
/// que no estaban habilitadas.
#[must_use = "hay que restaurar el estado de interrupciones"]
pub struct EstadoInterrupciones(bool);

impl EstadoInterrupciones {
    /// Indica si las interrupciones estaban habilitadas.
    pub fn estaban_habilitadas(&self) -> bool {
        self.0
    }
}

/// Apaga las interrupciones y devuelve el estado anterior.
#[inline]
pub fn apagar_interrupciones() -> EstadoInterrupciones {
    let estaban = interrupciones_habilitadas();
    if estaban {
        deshabilitar_interrupciones();
    }
    EstadoInterrupciones(estaban)
}

/// Restaura el estado que devolvió `apagar_interrupciones`.
#[inline]
pub fn restaurar_interrupciones(estado: EstadoInterrupciones) {
    if estado.0 {
        // SEGURIDAD: estaban habilitadas cuando se apagaron, y las secciones
        // abiertas desde entonces se cerraron en orden (las guardas se sueltan
        // en orden inverso), así que vuelve el estado que el llamador tenía.
        unsafe { habilitar_interrupciones() };
    }
}

/// Ejecuta `f` con las interrupciones apagadas y restaura el estado anterior.
#[inline]
pub fn sin_interrupciones<R>(f: impl FnOnce() -> R) -> R {
    let estado = apagar_interrupciones();
    let resultado = f();
    restaurar_interrupciones(estado);
    resultado
}

/// Detiene la CPU hasta la próxima interrupción (`hlt`). Con interrupciones
/// apagadas solo la despiertan NMI, SMI, INIT o un machine check.
#[inline]
pub fn detener() {
    // SEGURIDAD: `hlt` solo espera.
    unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
}

/// Habilita las interrupciones y detiene la CPU en un solo paso: `sti` deja
/// pasar una instrucción antes de aceptar interrupciones, así que ninguna se
/// pierde entre la decisión de dormir y el `hlt`.
///
/// # Seguridad
/// Igual que `habilitar_interrupciones`.
#[inline]
pub unsafe fn habilitar_y_detener() {
    // SEGURIDAD: igual que `habilitar_interrupciones`.
    unsafe { asm!("sti", "hlt", options(nomem, nostack, preserves_flags)) };
}

/// Pista para la CPU de que está en una espera giratoria (`pause`).
#[inline]
pub fn pausa() {
    // SEGURIDAD: `pause` no tiene efectos.
    unsafe { asm!("pause", options(nomem, nostack, preserves_flags)) };
}

// --- TLB y caché ----------------------------------------------------------------

/// Invalida la traducción de la página que contiene `direccion` en esta CPU.
#[inline]
pub fn invlpg(direccion: u64) {
    // SEGURIDAD: invalidar una traducción solo obliga a releer la tabla.
    unsafe { asm!("invlpg [{}]", in(reg) direccion, options(nostack, preserves_flags)) };
}

/// Tipos de `invpcid`.
pub mod tipo_invpcid {
    /// Una dirección de un PCID.
    pub const DIRECCION: u64 = 0;
    /// Todo un PCID (salvo páginas globales).
    pub const PCID: u64 = 1;
    /// Todos los PCID, incluidas las páginas globales.
    pub const TODO_CON_GLOBALES: u64 = 2;
    /// Todos los PCID, salvo las páginas globales.
    pub const TODO_SIN_GLOBALES: u64 = 3;
}

/// Invalida traducciones con `invpcid`.
///
/// # Seguridad
/// La CPU debe tener INVPCID (`caracteristicas().invpcid`); si no, #UD.
#[inline]
pub unsafe fn invpcid(tipo: u64, pcid: u64, direccion: u64) {
    let descriptor: [u64; 2] = [pcid & 0xFFF, direccion];
    // SEGURIDAD: la existencia de la instrucción la garantiza quien llama; el
    // descriptor vive en la pila durante la instrucción.
    unsafe {
        asm!("invpcid {}, [{}]", in(reg) tipo, in(reg) descriptor.as_ptr(), options(nostack, preserves_flags));
    }
}

/// Escribe a memoria y vacía todas las cachés de esta CPU. Muy caro: solo para
/// cambios de atributos de caché y la suspensión.
#[inline]
pub fn wbinvd() {
    // SEGURIDAD: vaciar la caché conserva los datos (los escribe antes).
    unsafe { asm!("wbinvd", options(nostack, preserves_flags)) };
}

/// Permite al núcleo tocar páginas de usuario (EFLAGS.AC = 1 con SMAP).
///
/// # Seguridad
/// La CPU debe tener SMAP (si no, #UD) y quien llama debe cerrar la ventana
/// con `clac` en cuanto termine el acceso acotado.
#[inline]
pub unsafe fn stac() {
    // SEGURIDAD: las condiciones las garantiza quien llama.
    unsafe { asm!("stac", options(nomem, nostack)) };
}

/// Cierra la ventana de acceso a páginas de usuario (EFLAGS.AC = 0).
///
/// # Seguridad
/// La CPU debe tener SMAP; si no, #UD.
#[inline]
pub unsafe fn clac() {
    // SEGURIDAD: la existencia de la instrucción la garantiza quien llama.
    unsafe { asm!("clac", options(nomem, nostack)) };
}

/// Barrera de carga: ninguna instrucción posterior empieza (ni de forma
/// especulativa) antes de que terminen las anteriores.
#[inline]
pub fn lfence() {
    // SEGURIDAD: una barrera no tiene efectos.
    unsafe { asm!("lfence", options(nostack, preserves_flags)) };
}

/// Barrera completa de memoria.
#[inline]
pub fn mfence() {
    // SEGURIDAD: una barrera no tiene efectos.
    unsafe { asm!("mfence", options(nostack, preserves_flags)) };
}

// --- Azar del hardware ------------------------------------------------------------

/// Un número de `rdrand`, o `None` si el generador no tenía uno listo.
///
/// # Seguridad
/// La CPU debe tener RDRAND (`caracteristicas::tiene_rdrand()`); si no, #UD.
#[inline]
pub unsafe fn rdrand64() -> Option<u64> {
    let valor: u64;
    let listo: u8;
    // SEGURIDAD: la existencia de la instrucción la garantiza quien llama.
    unsafe { asm!("rdrand {}", "setc {}", out(reg) valor, out(reg_byte) listo, options(nomem, nostack)) };
    if listo != 0 { Some(valor) } else { None }
}

/// Un número de `rdseed`, o `None` si la fuente no tenía uno listo.
///
/// # Seguridad
/// La CPU debe tener RDSEED (`caracteristicas::tiene_rdseed()`); si no, #UD.
#[inline]
pub unsafe fn rdseed64() -> Option<u64> {
    let valor: u64;
    let listo: u8;
    // SEGURIDAD: la existencia de la instrucción la garantiza quien llama.
    unsafe { asm!("rdseed {}", "setc {}", out(reg) valor, out(reg_byte) listo, options(nomem, nostack)) };
    if listo != 0 { Some(valor) } else { None }
}
