//! Instrucciones de la CPU que usa el cargador, cada una en su propio bloque mínimo.

use core::arch::asm;
use core::arch::x86_64::__cpuid_count;

/// Marca del contador de ciclos (TSC).
pub fn leer_tsc() -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: `rdtsc` solo lee el contador y escribe EAX y EDX, declarados como salidas.
    unsafe {
        asm!("rdtsc", out("eax") bajo, out("edx") alto, options(nomem, nostack, preserves_flags));
    }
    ((alto as u64) << 32) | bajo as u64
}

/// Resultado de CPUID.
#[derive(Clone, Copy)]
pub struct Cpuid {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
}

pub fn cpuid(hoja: u32, subhoja: u32) -> Cpuid {
    // SEGURIDAD: CPUID existe en todo x86_64 y no tiene efectos secundarios.
    let r = unsafe { __cpuid_count(hoja, subhoja) };
    Cpuid { eax: r.eax, ebx: r.ebx, ecx: r.ecx, edx: r.edx }
}

/// Mayor hoja básica de CPUID.
fn hoja_maxima() -> u32 {
    cpuid(0, 0).eax
}

pub fn tiene_rdrand() -> bool {
    hoja_maxima() >= 1 && cpuid(1, 0).ecx & (1 << 30) != 0
}

pub fn tiene_rdseed() -> bool {
    hoja_maxima() >= 7 && cpuid(7, 0).ebx & (1 << 18) != 0
}

/// ¿La CPU permite páginas de 1 GiB?
pub fn tiene_paginas_de_1_gib() -> bool {
    cpuid(0x8000_0000, 0).eax >= 0x8000_0001 && cpuid(0x8000_0001, 0).edx & (1 << 26) != 0
}

/// Lo que el cargador y el núcleo necesitan antes de poder mostrar nada más:
/// `None` si está todo, o qué falta, en palabras.
///
/// Los BIOS de Intel pueden esconder NX (IA32_MISC_ENABLE bit 34, «XD
/// disable»): entonces se vuelve a mostrar y se comprueba después, porque
/// encender EFER.NXE con él escondido da #GP.
pub fn falta_indispensable() -> Option<&'static str> {
    mostrar_nx();
    if cpuid(0x8000_0000, 0).eax < 0x8000_0001 {
        return Some("la CPU no informa sus características extendidas (CPUID 0x80000001)");
    }
    let basicas = cpuid(1, 0).edx;
    let extendidas = cpuid(0x8000_0001, 0).edx;
    // SEGURIDAD: el cargador corre en modo largo y anillo 0; leer CR4 no tiene efectos.
    let cr4 = unsafe { leer_cr4() };
    if basicas & (1 << 16) == 0 {
        Some("la CPU no tiene tabla de atributos de página (PAT)")
    } else if basicas & (1 << 13) == 0 {
        Some("la CPU no tiene páginas globales (PGE)")
    } else if basicas & (1 << 9) == 0 {
        Some("la CPU no tiene APIC local, o el BIOS lo apagó")
    } else if basicas & (1 << 24) == 0 {
        Some("la CPU no tiene FXSAVE/FXRSTOR")
    } else if extendidas & (1 << 11) == 0 {
        Some("la CPU no tiene SYSCALL/SYSRET")
    } else if extendidas & (1 << 20) == 0 {
        Some("la CPU no tiene páginas sin ejecución (NX/XD), o el BIOS las apagó")
    } else if cr4 & CR4_LA57 != 0 {
        Some("el BIOS dejó encendida la paginación de 5 niveles (LA57); hay que apagarla en su configuración")
    } else {
        None
    }
}

const MSR_MISC_ENABLE: u32 = 0x1A0;
/// «Limit CPUID Maxval»: el BIOS recorta las hojas para sistemas de los noventa.
const CPUID_LIMITADO: u64 = 1 << 22;
const XD_ESCONDIDO: u64 = 1 << 34;
const CR4_PGE: u64 = 1 << 7;
const CR4_LA57: u64 = 1 << 12;

/// Vuelve a mostrar NX y las hojas de CPUID en las CPU de Intel donde el BIOS
/// los escondió.
fn mostrar_nx() {
    let r = cpuid(0, 0);
    if (r.ebx, r.edx, r.ecx) != (0x756E_6547, 0x4965_6E69, 0x6C65_746E) {
        return;
    }
    // SEGURIDAD: IA32_MISC_ENABLE existe en toda CPU de Intel con modo largo
    // (familias 6 y 15 y posteriores); solo se apagan los
    // bits que esconden NX y las hojas altas de CPUID.
    unsafe {
        let valor = leer_msr(MSR_MISC_ENABLE);
        if valor & (XD_ESCONDIDO | CPUID_LIMITADO) != 0 {
            escribir_msr(MSR_MISC_ENABLE, valor & !(XD_ESCONDIDO | CPUID_LIMITADO));
        }
    }
}

/// # Seguridad
/// Anillo 0.
unsafe fn leer_cr4() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR4 en anillo 0 no tiene efectos.
    unsafe {
        asm!("mov {}, cr4", out(reg) valor, options(nomem, nostack, preserves_flags));
    }
    valor
}

/// Si el firmware usaba páginas globales, las apaga: así el cambio de CR3 del
/// salto no deja en la TLB traducciones globales de las tablas del firmware.
/// El núcleo las vuelve a encender.
///
/// # Seguridad
/// Interrupciones apagadas, después de salir de los servicios de arranque.
pub unsafe fn soltar_paginas_globales() {
    // SEGURIDAD: solo se apaga PGE, que no cambia ninguna traducción.
    unsafe {
        let cr4 = leer_cr4();
        if cr4 & CR4_PGE != 0 {
            asm!("mov cr4, {}", in(reg) cr4 & !CR4_PGE, options(nostack, preserves_flags));
        }
    }
}

/// Un número de RDSEED, con reintentos. Solo se llama si CPUID lo anuncia.
pub fn rdseed() -> Option<u64> {
    for _ in 0..32 {
        let valor: u64;
        let bien: u8;
        // SEGURIDAD: se llama solo si CPUID anuncia RDSEED; la instrucción solo
        // escribe el registro de salida y la bandera de acarreo, que `setc` copia.
        unsafe {
            asm!("rdseed {v}", "setc {ok}", v = out(reg) valor, ok = out(reg_byte) bien, options(nomem, nostack));
        }
        if bien != 0 {
            return Some(valor);
        }
    }
    None
}

/// Un número de RDRAND, con reintentos. Solo se llama si CPUID lo anuncia.
pub fn rdrand() -> Option<u64> {
    for _ in 0..10 {
        let valor: u64;
        let bien: u8;
        // SEGURIDAD: se llama solo si CPUID anuncia RDRAND; la instrucción solo
        // escribe el registro de salida y la bandera de acarreo, que `setc` copia.
        unsafe {
            asm!("rdrand {v}", "setc {ok}", v = out(reg) valor, ok = out(reg_byte) bien, options(nomem, nostack));
        }
        if bien != 0 {
            return Some(valor);
        }
    }
    None
}

/// # Seguridad
/// `msr` debe existir en esta CPU.
pub unsafe fn leer_msr(msr: u32) -> u64 {
    let bajo: u32;
    let alto: u32;
    // SEGURIDAD: lo garantiza quien llama.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") bajo, out("edx") alto, options(nomem, nostack, preserves_flags));
    }
    ((alto as u64) << 32) | bajo as u64
}

/// # Seguridad
/// `msr` debe existir y `valor` debe ser válido para él.
pub unsafe fn escribir_msr(msr: u32, valor: u64) {
    // SEGURIDAD: lo garantiza quien llama.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") valor as u32, in("edx") (valor >> 32) as u32, options(nomem, nostack, preserves_flags));
    }
}

pub const MSR_EFER: u32 = 0xC000_0080;
pub const EFER_NXE: u64 = 1 << 11;
pub const MSR_PAT: u32 = 0x277;
pub const CR0_WP: u64 = 1 << 16;

/// # Seguridad
/// Debe ejecutarse en modo largo con privilegio de núcleo (lo es todo el cargador).
pub unsafe fn leer_cr0() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer CR0 no tiene efectos.
    unsafe {
        asm!("mov {}, cr0", out(reg) valor, options(nomem, nostack, preserves_flags));
    }
    valor
}

/// # Seguridad
/// `valor` debe ser un CR0 válido que no desactive la paginación en uso.
pub unsafe fn escribir_cr0(valor: u64) {
    // SEGURIDAD: lo garantiza quien llama.
    unsafe {
        asm!("mov cr0, {}", in(reg) valor, options(nostack));
    }
}

/// Vacía y invalida los cachés de la CPU.
pub fn vaciar_caches() {
    // SEGURIDAD: `wbinvd` escribe a memoria los datos modificados e invalida los
    // cachés; no cambia ningún registro ni la memoria visible.
    unsafe {
        asm!("wbinvd", options(nostack, preserves_flags));
    }
}

/// Apaga las interrupciones.
pub fn sin_interrupciones() {
    // SEGURIDAD: `cli` solo cambia la bandera de interrupciones.
    unsafe {
        asm!("cli", options(nomem, nostack));
    }
}

/// Detiene la CPU para siempre, sin reiniciar.
pub fn detener() -> ! {
    loop {
        // SEGURIDAD: `cli; hlt` solo detiene este procesador hasta la próxima
        // interrupción no enmascarable, tras la cual el bucle vuelve a detenerlo.
        unsafe {
            asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

/// Carga las tablas de páginas del núcleo, pone la pila y salta a su entrada
/// con `info` en RDI. Esta rutina y la página siguiente quedan mapeadas en
/// identidad en esas tablas (ver `paginas.rs`): no debe ocupar más de dos páginas.
///
/// # Seguridad
/// - `cr3` es la raíz de tablas de páginas válidas que mapean esta función y la
///   página siguiente en identidad, la pila `pila` y la entrada `entrada`.
/// - Ya se salió de los servicios de arranque y EFER.NXE, CR0.WP y el PAT están listos.
/// - `entrada` es el punto de entrada del núcleo ya reubicado.
#[inline(never)]
pub unsafe fn saltar_al_nucleo(cr3: u64, pila: u64, entrada: u64, info: u64) -> ! {
    // SEGURIDAD: lo garantiza quien llama. Tras `mov cr3` solo se ejecutan
    // instrucciones de esta misma secuencia, que no leen memoria, y la
    // dirección de ejecución sigue mapeada en identidad. RBP se pone a cero para
    // cortar la cadena de marcos; como la secuencia no vuelve, no importa que
    // se destruya.
    unsafe {
        asm!(
            "cli",
            "cld",
            "mov cr3, {cr3}",
            "mov rsp, {pila}",
            "xor ebp, ebp",
            "jmp {entrada}",
            cr3 = in(reg) cr3,
            pila = in(reg) pila,
            entrada = in(reg) entrada,
            in("rdi") info,
            options(noreturn),
        );
    }
}

/// Dirección donde empieza `saltar_al_nucleo`.
pub fn direccion_del_salto() -> u64 {
    saltar_al_nucleo as usize as u64
}
