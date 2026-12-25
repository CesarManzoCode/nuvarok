//! MSR que pide un programa (`MsrLeer`, `MsrEscribir`), en cualquier CPU.
//!
//! El núcleo no sabe si el registro existe ni si admite el valor: `rdmsr` y
//! `wrmsr` se hacen en dos rutinas cuya instrucción tiene reparo. Si da #GP,
//! `fallos::excepcion` busca su dirección con `reparo` y sigue en la salida
//! con error de la rutina. Los MSR del propio núcleo van por `registros`, sin
//! reparo: ahí un #GP es un error del núcleo y se muestra entero.

use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::ipi;
use super::percpu::{self, MascaraCpus};

unsafe extern "C" {
    /// Lee `msr` en `*salida`; 0 = bien, 1 = #GP.
    fn nuvarok_cpu_leer_msr(msr: u32, salida: *mut u64) -> u32;
    /// Escribe `valor` en `msr`; 0 = bien, 1 = #GP.
    fn nuvarok_cpu_escribir_msr(msr: u32, valor: u64) -> u32;

    safe static nuvarok_cpu_rdmsr: u8;
    safe static nuvarok_cpu_wrmsr: u8;
    safe static nuvarok_cpu_msr_reparo: u8;
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_msr, "ax"

    .balign 16
    .globl nuvarok_cpu_leer_msr
nuvarok_cpu_leer_msr:
    movl %edi, %ecx
    .globl nuvarok_cpu_rdmsr
nuvarok_cpu_rdmsr:
    rdmsr
    shlq $32, %rdx
    movl %eax, %eax
    orq %rdx, %rax
    movq %rax, (%rsi)
    xorl %eax, %eax
    ret

    .balign 16
    .globl nuvarok_cpu_escribir_msr
nuvarok_cpu_escribir_msr:
    movl %edi, %ecx
    movl %esi, %eax
    movq %rsi, %rdx
    shrq $32, %rdx
    .globl nuvarok_cpu_wrmsr
nuvarok_cpu_wrmsr:
    wrmsr
    xorl %eax, %eax
    ret

    .balign 16
    .globl nuvarok_cpu_msr_reparo
nuvarok_cpu_msr_reparo:
    movl $1, %eax
    ret

    .popsection
    "#,
    options(att_syntax)
);

/// Dónde seguir si el #GP fue en una de las dos instrucciones de arriba.
pub fn reparo(rip: u64) -> Option<u64> {
    let en = |simbolo: *const u8| simbolo as u64 == rip;
    (en(&raw const nuvarok_cpu_rdmsr) || en(&raw const nuvarok_cpu_wrmsr)).then_some(&raw const nuvarok_cpu_msr_reparo as u64)
}

/// Lo que la CPU pedida hace y deja.
struct Pedido {
    msr: u32,
    escribir: bool,
    valor: AtomicU64,
    hecho: AtomicBool,
    fallo: AtomicBool,
}

/// Corre en la CPU pedida, con las interrupciones apagadas.
fn atender(dato: usize) {
    // SEGURIDAD: `dato` es la dirección del `Pedido` de `en_cpu`, que espera a
    // que esta función termine antes de soltarlo; se comparte solo para leer
    // y sus campos que cambian son atómicos.
    let p = unsafe { &*(dato as *const Pedido) };
    let mut leido = 0u64;
    // SEGURIDAD: la salida es una variable local y un #GP se repara. Leer un
    // MSR no rompe nada; lo que pueda romper una escritura lo asume el dueño
    // de la máquina, que levantó la protección `REGISTROS`.
    let mal = unsafe {
        if p.escribir {
            nuvarok_cpu_escribir_msr(p.msr, p.valor.load(Ordering::Acquire))
        } else {
            nuvarok_cpu_leer_msr(p.msr, &raw mut leido)
        }
    };
    if !p.escribir {
        p.valor.store(leido, Ordering::Relaxed);
    }
    p.fallo.store(mal != 0, Ordering::Relaxed);
    p.hecho.store(true, Ordering::Release);
}

fn en_cpu(cpu: usize, msr: u32, escribir: Option<u64>) -> Result<u64, Error> {
    percpu::de(cpu).ok_or(Error::FueraDeRango)?;
    let pedido = Pedido {
        msr,
        escribir: escribir.is_some(),
        valor: AtomicU64::new(escribir.unwrap_or(0)),
        hecho: AtomicBool::new(false),
        fallo: AtomicBool::new(false),
    };
    ipi::llamar_en(&MascaraCpus::solo(cpu), atender, &raw const pedido as usize, true);
    if !pedido.hecho.load(Ordering::Acquire) {
        // La CPU no está en línea.
        return Err(Error::EstadoIncorrecto);
    }
    if pedido.fallo.load(Ordering::Relaxed) {
        return Err(Error::Hardware);
    }
    Ok(pedido.valor.load(Ordering::Relaxed))
}

/// Lee `msr` en `cpu`. `Hardware` si no existe.
pub fn leer(cpu: usize, msr: u32) -> Result<u64, Error> {
    en_cpu(cpu, msr, None)
}

/// Escribe `msr` en `cpu`. `Hardware` si no existe o no admite el valor.
pub fn escribir(cpu: usize, msr: u32, valor: u64) -> Result<(), Error> {
    en_cpu(cpu, msr, Some(valor)).map(drop)
}

/// Lee `msr` en la CPU que ejecuta; `None` si no existe. Sirve en cualquier
/// contexto. Para registros que CPUID no anuncia: los demás, por `registros`.
pub fn leer_aqui(msr: u32) -> Option<u64> {
    let mut valor = 0u64;
    // SEGURIDAD: la salida es una variable local y un #GP se repara.
    let mal = unsafe { nuvarok_cpu_leer_msr(msr, &raw mut valor) };
    (mal == 0).then_some(valor)
}

/// Escribe `msr` en la CPU que ejecuta; `false` si no existe o no admite el valor.
///
/// # Seguridad
/// Quien llama responde por lo que haga el registro con ese valor.
pub unsafe fn escribir_aqui(msr: u32, valor: u64) -> bool {
    // SEGURIDAD: un #GP se repara; lo demás lo garantiza quien llama.
    unsafe { nuvarok_cpu_escribir_msr(msr, valor) == 0 }
}
