//! Suspensión a RAM (S3) y despertar.
//!
//! Zona protegida (ver la declaración `energia`): las rutinas de ensamblador,
//! el orden de la secuencia y la reposición de cada CPU.
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 4.
//!
//! # Secuencia
//! En el hilo que pide la suspensión (contexto de hilo, interrupciones
//! habilitadas):
//! 1. Aviso a los programas (`EVENTO_SUSPENDIENDO`) y espera de su
//!    conformidad, con plazo (`eventos::avisar_suspension`).
//! 2. Alarma del reloj, si se pidió; armado de los aparatos que despiertan
//!    (`_DSW`/`_PSW`); `_PTS(3)`.
//! 3. Llamada remota a todas las CPU en línea con `fase`:
//!    - Cada secundaria guarda su estado (registros de control, MSR,
//!      registros de depuración, MTRR, estado vectorial vivo), se estaciona
//!      (vacía su caché y gira) y avisa.
//!    - La de arranque guarda su estado, espera a todas (5 s), corre los
//!      participantes, copia los IOAPIC, avisa al reloj, deja habilitado solo
//!      lo que despierta, instala el trampolín con su propia entrada de
//!      reanudación, pone el vector de la FACS, vacía la caché y escribe
//!      SLP_TYP y SLP_EN de `\_S3`.
//! 4. Al despertar, el firmware entra al trampolín en la CPU de arranque; la
//!    entrada de energía carga la CR3, vuelve a la pila guardada y repone la
//!    CPU (`cpu::reanudar_esta_cpu` y lo guardado). Después: PIC enmascarado,
//!    IOAPIC, reloj, participantes, modo ACPI, eventos en marcha, y cada
//!    secundaria se despierta con INIT-SIPI-SIPI hacia la misma entrada con
//!    su propio contexto.
//! 5. De vuelta en el hilo: `_WAK(3)`, desarmado de los aparatos, alarma
//!    cancelada y `REANUDADO` a los programas.
//!
//! `_PTS` va antes de estacionar las CPU y `_WAK` después de despertarlas.
//! Si algo falla antes de dormir, todo se deshace en orden inverso, se llama
//! `_WAK(3)` y la llamada devuelve el error con el detalle en el registro. Si
//! algo falla después de despertar, el sistema ya no es coherente: es un
//! fallo del núcleo y se muestra completo (D-035).

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::aparatos_acpi::suspension as estado_suspension;
use comun::llamadas::{Error, PLAZO_INFINITO, Suspension, evento_energia};

use super::eventos::{self, SinConformidad};
use super::{frecuencia, plataforma, registros_acpi, reposo_activo};
use crate::acpi::aml;
use crate::cpu::fpu::AreaVectorial;
use crate::cpu::percpu::{self, DatosCpu, MascaraCpus};
use crate::cpu::registros::{self, cr4, msr};
use crate::cpu::{apic, caracteristicas, trampolin};
use crate::memoria::respaldo;
use crate::sinc::{Candado, Una};
use crate::tareas::Proceso;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Estado de reposo de ACPI que se implementa.
const ESTADO_S3: u8 = 3;
/// Hibernación: la instantánea usa la misma secuencia (ver `hibernacion`).
const ESTADO_S4: u8 = 4;
/// Plazo para que las demás CPU se estacionen.
const ESPERA_ESTACIONAR_NS: u64 = 5_000_000_000;
/// Plazo para que vuelva de su respaldo la memoria de los que siguen corriendo.
const PLAZO_TRAER_NS: i64 = 10_000_000_000;
/// Si tras escribir SLP_EN la CPU sigue despierta este tiempo, no durmió.
const ESPERA_ENTRADA_NS: u64 = 3_000_000_000;
/// Arranque de una secundaria al despertar (los mismos tiempos que `cpu::smp`).
const ESPERA_INIT_NS: u64 = 10_000_000;
const ESPERA_SIPI_NS: u64 = 200_000;
const LIMITE_SECUNDARIA_NS: u64 = 1_000_000_000;
/// Bits de dirección de la CR3 (sin PCID).
const MASCARA_CR3: u64 = 0x000F_FFFF_FFFF_F000;

// MSR que se guardan y reponen en cada CPU.
const MSR_VM_HSAVE_PA: u32 = 0xC001_0117;
const MSRS: [u32; 16] = [
    msr::EFER,
    msr::STAR,
    msr::LSTAR,
    msr::CSTAR,
    msr::SFMASK,
    msr::FS_BASE,
    msr::KERNEL_GS_BASE,
    msr::TSC_AUX,
    msr::PAT,
    msr::SPEC_CTRL,
    msr::XSS,
    MSR_VM_HSAVE_PA,
    // Pila sombra (I-022). S_CET no va: la vuelve a encender `sin_pila_sombra`
    // al volver de la rutina de suspensión, en el punto exacto donde estaba.
    msr::U_CET,
    msr::PL0_SSP,
    msr::PL3_SSP,
    msr::ISST_ADDR,
];

// MTRR.
const MSR_MTRR_CAP: u32 = 0xFE;
const MSR_MTRR_TIPO_DEFECTO: u32 = 0x2FF;
const MSR_MTRR_VARIABLES: u32 = 0x200;
const MSR_MTRR_FIJOS: [u32; 11] = [0x250, 0x258, 0x259, 0x268, 0x269, 0x26A, 0x26B, 0x26C, 0x26D, 0x26E, 0x26F];
const MAX_MTRR_VARIABLES: usize = 16;
const MTRR_CAP_FIJOS: u64 = 1 << 8;
const MTRR_HABILITADOS: u64 = (1 << 11) | (1 << 10);
const CPUID1_EDX_MTRR: u32 = 1 << 12;
const CR0_CD: u64 = 1 << 30;
const CR0_NW: u64 = 1 << 29;

// Correcciones hechas al reponer (se informan después).
const CORREGIDO_CR: u32 = 1 << 0;
const CORREGIDO_MSR: u32 = 1 << 1;
const CORREGIDO_MTRR: u32 = 1 << 2;

#[derive(Clone, Copy, Default)]
struct Mtrr {
    presentes: bool,
    tipo_defecto: u64,
    con_fijos: bool,
    fijos: [u64; 11],
    cantidad_variables: usize,
    variables: [u64; 2 * MAX_MTRR_VARIABLES],
}

#[derive(Clone, Copy, Default)]
struct EstadoCpu {
    cr0: u64,
    cr3: u64,
    cr4: u64,
    cr8: u64,
    xcr0: Option<u64>,
    msrs: [Option<u64>; MSRS.len()],
    /// DR0..DR3, DR6, DR7.
    depuracion: [u64; 6],
    mtrr: Mtrr,
}

/// Contexto de suspensión de una CPU.
///
/// Solo lo escribe su CPU, salvo las banderas atómicas; la CPU de arranque
/// lee `registros` y `estado` de una secundaria después de verla
/// estacionada (adquirir sobre `estacionada`).
#[repr(C, align(64))]
struct ContextoCpu {
    /// rbx, rbp, r12, r13, r14, r15, rsp: los usan las rutinas de
    /// ensamblador con desplazamientos fijos. Debe ser el primer campo.
    registros: UnsafeCell<[u64; 7]>,
    datos: &'static DatosCpu,
    estado: UnsafeCell<EstadoCpu>,
    vectorial: UnsafeCell<AreaVectorial>,
    /// Generación en que se estacionó.
    estacionada: AtomicU64,
    /// Generación de la que volvió.
    reanudada: AtomicU64,
    /// Error al reponerse (código de `Error`, 0 = ninguno).
    fallo: AtomicU64,
    correcciones: AtomicU32,
}

// SEGURIDAD: las partes no atómicas las escribe solo la CPU dueña (con las
// interrupciones apagadas), y la de arranque las lee después de una
// sincronización liberar/adquirir sobre `estacionada`.
unsafe impl Sync for ContextoCpu {}

static CONTEXTOS: Una<Vec<ContextoCpu>> = Una::new();

/// Generación de la suspensión en curso (sube en cada intento).
static GENERACION: AtomicU64 = AtomicU64::new(0);
/// Las CPU estacionadas en esta generación pueden volver sin haber dormido.
static LIBERADA: AtomicU64 = AtomicU64::new(0);
/// La CPU de arranque terminó la secuencia de esta generación.
static TERMINADA: AtomicU64 = AtomicU64::new(0);
static TERMINO: ColaEspera = ColaEspera::nueva();
static EN_CURSO: AtomicBool = AtomicBool::new(false);
/// SLP_TYPa | SLP_TYPb << 8 de `\_S3`.
static TIPOS_S3: AtomicU32 = AtomicU32::new(0);
static CON_ALARMA: AtomicBool = AtomicBool::new(false);
/// Estado de PM1 al despertar (la causa).
static CAUSA: AtomicU32 = AtomicU32::new(0);
static FALLO: Candado<Option<Fallo>> = Candado::new(None);
/// Avisos de la reposición que no detienen el sistema (se informan en el hilo).
static AVISO_MODO_ACPI: Candado<Option<Error>> = Candado::new(None);
/// La secuencia en curso es la instantánea de la hibernación (S4): la CPU de
/// arranque llama a `hibernacion::tomar_instantanea` en vez de `entrar_s3`.
static MODO_S4: AtomicBool = AtomicBool::new(false);
/// La CPU de arranque volvió por `nuvarok_energia_reanudar_64` en modo S4: la
/// máquina se restauró desde la imagen. Se escribe después de la instantánea,
/// así que en la imagen siempre vale `false`.
static RESTAURADA: AtomicBool = AtomicBool::new(false);
/// Unidades de la IOMMU vueltas a encender al restaurar (o el error).
static IOMMU_RESTAURADA: Candado<Option<Result<usize, Error>>> = Candado::new(None);

/// Por qué no se durmió.
#[derive(Clone, Copy, Debug)]
enum Fallo {
    NoSeEstaciono { cpu: usize },
    Participante { nombre: &'static str, error: Error },
    Registros(Error),
    Trampolin(Error),
    SinFacs,
    Escritura(Error),
    NoDurmio,
}

impl Fallo {
    fn error(&self) -> Error {
        match *self {
            Fallo::NoSeEstaciono { .. } => Error::PlazoVencido,
            Fallo::Participante { error, .. } => error,
            Fallo::Registros(e) | Fallo::Trampolin(e) | Fallo::Escritura(e) => e,
            Fallo::SinFacs => Error::NoSoportado,
            Fallo::NoDurmio => Error::Hardware,
        }
    }
}

fn fallar(fallo: Fallo) {
    *FALLO.lock() = Some(fallo);
}

// --- Ensamblador ----------------------------------------------------------------------------

unsafe extern "C" {
    /// Guarda rbx, rbp, r12–r15 y rsp en `registros` (el primer campo del
    /// `ContextoCpu`, así que su dirección es la del contexto) y llama a
    /// `funcion(dato)`. Vuelve con lo que devuelva `funcion` o, si la CPU
    /// durmió y entró por `nuvarok_energia_reanudar_64`, con 0.
    fn nuvarok_energia_guardar_y_llamar(registros: *mut [u64; 7], funcion: extern "C" fn(usize) -> u64, dato: usize) -> u64;
    /// Entrada de 64 bits al despertar (contrato del trampolín: `rdi` =
    /// contexto, `rsi` = CR3).
    safe static nuvarok_energia_reanudar_64: u8;
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_energia, "ax"
    .balign 16
    .globl nuvarok_energia_guardar_y_llamar
nuvarok_energia_guardar_y_llamar:
    movq %rbx, 0(%rdi)
    movq %rbp, 8(%rdi)
    movq %r12, 16(%rdi)
    movq %r13, 24(%rdi)
    movq %r14, 32(%rdi)
    movq %r15, 40(%rdi)
    movq %rsp, 48(%rdi)
    subq $8, %rsp
    movq %rdx, %rdi
    call *%rsi
    addq $8, %rsp
    ret

    .balign 16
    .globl nuvarok_energia_reanudar_64
nuvarok_energia_reanudar_64:
    movq %rsi, %cr3
    movq 48(%rdi), %rsp
    subq $8, %rsp
    movq %rdi, %rbx
    xorl %ebp, %ebp
    call {reanudar}
    movq %rbx, %rdi
    movq 0(%rdi), %rbx
    movq 8(%rdi), %rbp
    movq 16(%rdi), %r12
    movq 24(%rdi), %r13
    movq 32(%rdi), %r14
    movq 40(%rdi), %r15
    movq 48(%rdi), %rsp
    xorl %eax, %eax
    ret
    .popsection
    "#,
    reanudar = sym reanudar_en_rust,
    options(att_syntax)
);

// --- Estado de cada CPU ---------------------------------------------------------------------

fn msr_presente(numero: u32) -> bool {
    let c = caracteristicas::caracteristicas();
    match numero {
        msr::SPEC_CTRL => c.ibrs || c.stibp || c.ssbd,
        msr::XSS => c.xsaves,
        msr::TSC_AUX => c.tiene_tsc_aux(),
        MSR_VM_HSAVE_PA => c.svm,
        msr::U_CET | msr::PL3_SSP => crate::cpu::pila_sombra::usuario_activa(),
        msr::PL0_SSP | msr::ISST_ADDR => crate::cpu::pila_sombra::nucleo_elegida(),
        _ => true,
    }
}

fn leer_depuracion() -> [u64; 6] {
    let (d0, d1, d2, d3, d6, d7): (u64, u64, u64, u64, u64, u64);
    // SEGURIDAD: leer los registros de depuración en el anillo 0 no tiene efectos.
    unsafe {
        asm!(
            "mov {0}, dr0", "mov {1}, dr1", "mov {2}, dr2", "mov {3}, dr3", "mov {4}, dr6", "mov {5}, dr7",
            out(reg) d0, out(reg) d1, out(reg) d2, out(reg) d3, out(reg) d6, out(reg) d7,
            options(nomem, nostack, preserves_flags)
        );
    }
    [d0, d1, d2, d3, d6, d7]
}

/// # Seguridad
/// Interrupciones apagadas; los valores son los que esta CPU tenía antes de dormir.
unsafe fn escribir_depuracion(d: &[u64; 6]) {
    // SEGURIDAD: lo exige la función; son los valores que el núcleo tenía puestos.
    unsafe {
        asm!(
            "mov dr0, {0}", "mov dr1, {1}", "mov dr2, {2}", "mov dr3, {3}", "mov dr6, {4}", "mov dr7, {5}",
            in(reg) d[0], in(reg) d[1], in(reg) d[2], in(reg) d[3], in(reg) d[4], in(reg) d[5],
            options(nomem, nostack, preserves_flags)
        );
    }
}

fn leer_mtrr() -> Mtrr {
    let mut m = Mtrr::default();
    if registros::cpuid(1, 0).edx & CPUID1_EDX_MTRR == 0 {
        return m;
    }
    m.presentes = true;
    let cap = registros::leer_msr(MSR_MTRR_CAP);
    m.tipo_defecto = registros::leer_msr(MSR_MTRR_TIPO_DEFECTO);
    m.con_fijos = cap & MTRR_CAP_FIJOS != 0;
    if m.con_fijos {
        for (valor, numero) in m.fijos.iter_mut().zip(MSR_MTRR_FIJOS) {
            *valor = registros::leer_msr(numero);
        }
    }
    m.cantidad_variables = ((cap & 0xFF) as usize).min(MAX_MTRR_VARIABLES);
    for i in 0..2 * m.cantidad_variables {
        m.variables[i] = registros::leer_msr(MSR_MTRR_VARIABLES + i as u32);
    }
    m
}

fn mtrr_iguales(a: &Mtrr, b: &Mtrr) -> bool {
    a.tipo_defecto == b.tipo_defecto
        && (!a.con_fijos || a.fijos == b.fijos)
        && a.variables[..2 * a.cantidad_variables] == b.variables[..2 * a.cantidad_variables]
}

/// Vacía las TLB de esta CPU (todas las PCID y las globales).
///
/// # Seguridad
/// Interrupciones apagadas; CR4 tiene PGE.
unsafe fn vaciar_tlb(cr4_valor: u64) {
    // SEGURIDAD: apagar y volver a poner PGE vacía todas las TLB; el resto de CR4 no cambia.
    unsafe {
        registros::escribir_cr4(cr4_valor & !cr4::PGE);
        registros::escribir_cr4(cr4_valor);
    }
}

/// Escribe las MTRR guardadas con el procedimiento de la arquitectura:
/// caché apagada, caché vaciada, MTRR deshabilitadas, escritura, caché
/// vaciada y todo de vuelta.
///
/// # Seguridad
/// Interrupciones apagadas, en la CPU dueña de `m`; las demás CPU no
/// cambian sus MTRR al mismo tiempo.
unsafe fn escribir_mtrr(m: &Mtrr) {
    let cr0 = registros::leer_cr0();
    let cr4_valor = registros::leer_cr4();
    // SEGURIDAD: lo exige la función; CD y NW se reponen al final, y los MSR
    // de MTRR existen (`presentes`) con los valores que esta CPU tenía.
    unsafe {
        registros::escribir_cr0((cr0 | CR0_CD) & !CR0_NW);
        registros::wbinvd();
        vaciar_tlb(cr4_valor | cr4::PGE);
        registros::escribir_msr(MSR_MTRR_TIPO_DEFECTO, m.tipo_defecto & !MTRR_HABILITADOS);
        if m.con_fijos {
            for (valor, numero) in m.fijos.iter().zip(MSR_MTRR_FIJOS) {
                registros::escribir_msr(numero, *valor);
            }
        }
        for i in 0..2 * m.cantidad_variables {
            registros::escribir_msr(MSR_MTRR_VARIABLES + i as u32, m.variables[i]);
        }
        registros::wbinvd();
        vaciar_tlb(cr4_valor | cr4::PGE);
        registros::escribir_msr(MSR_MTRR_TIPO_DEFECTO, m.tipo_defecto);
        registros::escribir_cr0(cr0);
        registros::escribir_cr4(cr4_valor);
    }
}

/// Guarda el estado de esta CPU en su contexto. Interrupciones apagadas.
fn guardar_estado(ctx: &ContextoCpu) {
    let c = caracteristicas::caracteristicas();
    let mut e = EstadoCpu {
        cr0: registros::leer_cr0(),
        cr3: registros::leer_cr3(),
        cr4: registros::leer_cr4(),
        cr8: registros::leer_cr8(),
        // SEGURIDAD: con XSAVE la CPU tiene CR4.OSXSAVE (`activar_en_esta_cpu`).
        xcr0: c.xsave.then(|| unsafe { registros::leer_xcr0() }),
        msrs: [None; MSRS.len()],
        depuracion: leer_depuracion(),
        mtrr: leer_mtrr(),
    };
    for (valor, numero) in e.msrs.iter_mut().zip(MSRS) {
        if msr_presente(numero) {
            *valor = Some(registros::leer_msr(numero));
        }
    }
    // SEGURIDAD: solo esta CPU escribe su contexto, con las interrupciones
    // apagadas; la de arranque lo lee después de `estacionada` (liberar).
    unsafe {
        *ctx.estado.get() = e;
        (*ctx.vectorial.get()).guardar();
    }
}

/// Repone en esta CPU lo guardado (después de `cpu::reanudar_esta_cpu`).
/// Interrupciones apagadas.
fn reponer_estado(ctx: &ContextoCpu) {
    // SEGURIDAD: solo esta CPU usa su contexto mientras se repone.
    let e = unsafe { &*ctx.estado.get() };
    let mut correcciones = 0;
    // SEGURIDAD: todos los valores son los que esta CPU tenía antes de
    // dormir, en el orden que exige la arquitectura: CR4 antes que XCR0
    // (OSXSAVE), la CR3 con su PCID al final (con PCIDE ya puesto).
    unsafe {
        if registros::leer_cr4() != e.cr4 {
            registros::escribir_cr4(e.cr4);
            correcciones |= CORREGIDO_CR;
        }
        if registros::leer_cr0() != e.cr0 {
            registros::escribir_cr0(e.cr0);
            correcciones |= CORREGIDO_CR;
        }
        if let Some(xcr0) = e.xcr0
            && registros::leer_xcr0() != xcr0
        {
            registros::escribir_xcr0(xcr0);
            correcciones |= CORREGIDO_CR;
        }
        for (valor, numero) in e.msrs.iter().zip(MSRS) {
            if let Some(valor) = *valor
                && registros::leer_msr(numero) != valor
            {
                registros::escribir_msr(numero, valor);
                // FS y GS de usuario y los punteros de la pila sombra son
                // del hilo que corre (la CPU despierta sin ellos): no son correcciones.
                if !matches!(
                    numero,
                    msr::FS_BASE | msr::KERNEL_GS_BASE | msr::U_CET | msr::PL0_SSP | msr::PL3_SSP | msr::ISST_ADDR
                ) {
                    correcciones |= CORREGIDO_MSR;
                }
            }
        }
        if e.mtrr.presentes && !mtrr_iguales(&e.mtrr, &leer_mtrr()) {
            escribir_mtrr(&e.mtrr);
            correcciones |= CORREGIDO_MTRR;
        }
        escribir_depuracion(&e.depuracion);
        registros::escribir_cr8(e.cr8);
        registros::escribir_cr3(e.cr3);
        (*ctx.vectorial.get()).restaurar();
    }
    ctx.correcciones.store(correcciones, Ordering::Relaxed);
}

/// Primera función de Rust al despertar, en la pila guardada de la CPU.
extern "C" fn reanudar_en_rust(contexto: *const ContextoCpu) {
    // SEGURIDAD: es el contexto que `entrar_s3` o `reanudar_secundarias`
    // pusieron como dato del trampolín; vive en `CONTEXTOS`, que no se libera.
    let ctx = unsafe { &*contexto };
    let es_arranque = ctx.datos.indice() == 0;
    // SEGURIDAD: interrupciones apagadas (trampolín), `datos` es el de esta
    // CPU y nada usó GS ni la IDT desde que despertó.
    if let Err(e) = unsafe { crate::cpu::reanudar_esta_cpu(ctx.datos) } {
        if es_arranque {
            panic!("energía: la CPU de arranque no se pudo reponer al despertar de S3: {:?}", e);
        }
        ctx.fallo.store(e as i64 as u64, Ordering::Release);
        crate::cpu::ipi::detener_esta_cpu();
    }
    reponer_estado(ctx);
    if !es_arranque
        && let Err(e) = crate::reloj::reanudar_cpu()
    {
        ctx.fallo.store(e as i64 as u64, Ordering::Release);
        crate::cpu::ipi::detener_esta_cpu();
    }
    super::reposo::preparar_esta_cpu();
    frecuencia::reaplicar_en_esta_cpu();
    super::termico::iniciar_en_esta_cpu();
}

// --- Fases en cada CPU ----------------------------------------------------------------------

fn contextos() -> &'static [ContextoCpu] {
    CONTEXTOS.intentar_obtener().map(Vec::as_slice).unwrap_or(&[])
}

/// Lo que corre cada CPU en la llamada remota de la suspensión.
fn fase(generacion: usize) {
    let generacion = generacion as u64;
    let Some(ctx) = contextos().get(percpu::indice()) else { return };
    // VT-x se apaga antes de guardar el estado (CR4 queda sin VMXE) y vuelve
    // con el VMCS que esta CPU tenía.
    crate::virtualizacion::suspender_cpu();
    if ctx.datos.indice() == 0 {
        coordinar(ctx, generacion);
    } else {
        estacionar(ctx, generacion);
    }
    crate::virtualizacion::reanudar_cpu();
}

fn estacionar(ctx: &ContextoCpu, generacion: u64) {
    if LIBERADA.load(Ordering::Acquire) >= generacion {
        return;
    }
    guardar_estado(ctx);
    // SEGURIDAD: `ctx` es el contexto de esta CPU (su primer campo son los
    // registros que espera la rutina) y `esperar_estacionada` es `extern "C"`.
    // Con la pila sombra del núcleo apagada: al despertar, la CPU viene con
    // S_CET en 0 y `sin_pila_sombra` la reanuda donde estaba (I-022).
    let _ = crate::cpu::pila_sombra::sin_pila_sombra(|| unsafe {
        nuvarok_energia_guardar_y_llamar(ctx.registros.get(), esperar_estacionada, generacion as usize)
    });
    ctx.reanudada.store(generacion, Ordering::Release);
}

/// Estacionada: avisa, vacía la caché y gira hasta que la liberen o se apague.
extern "C" fn esperar_estacionada(generacion: usize) -> u64 {
    let generacion = generacion as u64;
    if let Some(ctx) = contextos().get(percpu::indice()) {
        ctx.estacionada.store(generacion, Ordering::Release);
    }
    registros::wbinvd();
    while LIBERADA.load(Ordering::Acquire) < generacion {
        registros::pausa();
    }
    1
}

/// Espera a que todas las demás CPU en línea estén estacionadas.
fn esperar_estacionadas(generacion: u64) -> Result<(), usize> {
    let limite = crate::reloj::ns_a_tsc(ESPERA_ESTACIONAR_NS);
    let inicio = registros::leer_tsc();
    let todas = contextos();
    loop {
        let falta = percpu::todas()
            .filter(|d| d.indice() != 0 && d.en_linea())
            .find(|d| todas.get(d.indice()).is_none_or(|c| c.estacionada.load(Ordering::Acquire) != generacion));
        match falta {
            None => return Ok(()),
            Some(d) if registros::leer_tsc().wrapping_sub(inicio) > limite => return Err(d.indice()),
            Some(_) => registros::pausa(),
        }
    }
}

fn terminar(generacion: u64) {
    LIBERADA.store(generacion, Ordering::Release);
    TERMINADA.store(generacion, Ordering::Release);
    TERMINO.despertar_todos();
}

/// La CPU de arranque: estaciona a las demás, duerme y despierta todo.
fn coordinar(ctx: &ContextoCpu, generacion: u64) {
    guardar_estado(ctx);
    if let Err(cpu) = esperar_estacionadas(generacion) {
        fallar(Fallo::NoSeEstaciono { cpu });
        terminar(generacion);
        return;
    }
    if let Err((nombre, error)) = plataforma::participantes_antes() {
        fallar(Fallo::Participante { nombre, error });
        terminar(generacion);
        return;
    }
    plataforma::guardar_ioapics();
    crate::reloj::suspender();
    let s4 = MODO_S4.load(Ordering::Acquire);
    let estado = if s4 { ESTADO_S4 } else { ESTADO_S3 };
    if let Err(e) = eventos::habilitar_solo_despertar(estado, !s4 && CON_ALARMA.load(Ordering::Relaxed)) {
        fallar(Fallo::Registros(e));
        let _ = eventos::volver_a_marcha();
        plataforma::participantes_al_despertar();
        terminar(generacion);
        return;
    }

    let accion: extern "C" fn(usize) -> u64 = if s4 { super::hibernacion::tomar_instantanea } else { entrar_s3 };
    // SEGURIDAD: `ctx` es el contexto de esta CPU y `accion` es `extern "C"`.
    // Con la pila sombra del núcleo apagada (ver `estacionar`): la instantánea
    // de S4 y el regreso de S3 vuelven por aquí sin la pila sombra de antes.
    let resultado = crate::cpu::pila_sombra::sin_pila_sombra(|| unsafe {
        nuvarok_energia_guardar_y_llamar(ctx.registros.get(), accion, generacion as usize)
    });
    if resultado != 0 {
        // No durmió: el hardware no perdió nada.
        let _ = eventos::volver_a_marcha();
        plataforma::participantes_al_despertar();
        terminar(generacion);
        return;
    }

    // Despertó (o, en S4, el cargador restauró la imagen y saltó aquí):
    // `reanudar_en_rust` ya repuso esta CPU.
    if s4 {
        RESTAURADA.store(true, Ordering::Release);
    }
    apic::enmascarar_pic();
    // Intel VT-d: las entradas de los IOAPIC nombran su tabla de remapeo, así
    // que la IOMMU vuelve antes que ellos (de S3 y de S4). En AMD, `None`.
    let intel = crate::aparatos::iommu::reponer_antes_de_ioapics();
    if !s4 && let Some(Err(e)) = intel {
        panic!("energía: la IOMMU Intel no se pudo reponer al despertar de S3: {:?}", e);
    }
    plataforma::restaurar_ioapics();
    if let Err(e) = crate::reloj::reanudar() {
        panic!("energía: el reloj no se pudo reponer al despertar de S{}: {:?}", estado, e);
    }
    if s4 {
        // El firmware del arranque que restauró la imagen reinició la IOMMU:
        // se vuelve a encender antes de habilitar interrupciones (las
        // entradas del IOAPIC ya están en el formato remapeado).
        *IOMMU_RESTAURADA.lock() = Some(intel.unwrap_or_else(crate::aparatos::iommu::reencender));
    }
    plataforma::participantes_al_despertar();
    if let Err(e) = registros_acpi::activar_modo_acpi() {
        *AVISO_MODO_ACPI.lock() = Some(e);
    }
    let _ = registros_acpi::limpiar_despertar();
    match eventos::volver_a_marcha() {
        Ok(causa) => CAUSA.store(u32::from(causa), Ordering::Relaxed),
        Err(e) => panic!("energía: no se pudieron reponer los eventos de ACPI al despertar de S3: {:?}", e),
    }
    reanudar_secundarias(generacion);
    terminar(generacion);
}

/// Instala el trampolín, pone el vector y escribe el estado de reposo. Solo
/// vuelve (con 1) si no durmió; el detalle queda en `FALLO`.
extern "C" fn entrar_s3(_generacion: usize) -> u64 {
    let Some(ctx) = contextos().first() else {
        fallar(Fallo::Trampolin(Error::EstadoIncorrecto));
        return 1;
    };
    // SEGURIDAD: esta CPU acaba de guardar sus registros y su estado.
    let (pila, cr3) = unsafe { ((*ctx.registros.get())[6], (*ctx.estado.get()).cr3) };
    let entrada = (&raw const nuvarok_energia_reanudar_64) as u64;
    if let Err(e) = trampolin::instalar_trampolin(entrada, cr3 & MASCARA_CR3, pila, core::ptr::from_ref(ctx) as u64) {
        fallar(Fallo::Trampolin(e));
        return 1;
    }
    let (Some(facs), Some(pagina)) = (crate::acpi::otras::facs(), trampolin::pagina_trampolin()) else {
        fallar(Fallo::SinFacs);
        return 1;
    };
    facs.fijar_vector_reactivacion_32(pagina as u32);
    if facs.vector_64_soportado() && facs.fijar_vector_reactivacion_64(0).is_err() {
        fallar(Fallo::SinFacs);
        return 1;
    }
    let tipos = TIPOS_S3.load(Ordering::Relaxed);
    registros::wbinvd();
    if let Err(e) = registros_acpi::escribir_reposo(tipos as u8, (tipos >> 8) as u8) {
        fallar(Fallo::Escritura(e));
        return 1;
    }
    crate::reloj::esperar_ns(ESPERA_ENTRADA_NS);
    fallar(Fallo::NoDurmio);
    1
}

/// Despierta cada secundaria hacia su contexto, de a una.
fn reanudar_secundarias(generacion: u64) {
    let entrada = (&raw const nuvarok_energia_reanudar_64) as u64;
    let limite = crate::reloj::ns_a_tsc(LIMITE_SECUNDARIA_NS);
    for ctx in contextos().iter().skip(1) {
        if ctx.estacionada.load(Ordering::Acquire) != generacion {
            continue;
        }
        let indice = ctx.datos.indice();
        let apic_id = ctx.datos.id_apic();
        // SEGURIDAD: la secundaria escribió su contexto antes de estacionarse
        // (adquirido arriba) y no lo toca hasta despertar.
        let (pila, cr3) = unsafe { ((*ctx.registros.get())[6], (*ctx.estado.get()).cr3) };
        if let Err(e) = trampolin::instalar_trampolin(entrada, cr3 & MASCARA_CR3, pila, core::ptr::from_ref(ctx) as u64) {
            panic!("energía: no se pudo instalar el trampolín para despertar la CPU {}: {:?}", indice, e);
        }
        let Some(pagina) = trampolin::pagina_trampolin() else {
            panic!("energía: el trampolín desapareció al despertar la CPU {}", indice);
        };
        let vector = (pagina >> 12) as u8;
        apic::enviar_init(apic_id);
        crate::reloj::esperar_ns(ESPERA_INIT_NS);
        apic::enviar_sipi(apic_id, vector);
        crate::reloj::esperar_ns(ESPERA_SIPI_NS);
        apic::enviar_sipi(apic_id, vector);
        let inicio = registros::leer_tsc();
        loop {
            if ctx.reanudada.load(Ordering::Acquire) == generacion {
                break;
            }
            let fallo = ctx.fallo.load(Ordering::Acquire);
            if fallo != 0 {
                panic!(
                    "energía: la CPU {} (APIC {}) despertó de S3 pero no se pudo reponer: {:?}",
                    indice,
                    apic_id,
                    Error::desde_codigo(-(fallo as i64))
                );
            }
            if registros::leer_tsc().wrapping_sub(inicio) > limite {
                let etapa = trampolin::etapa();
                panic!(
                    "energía: la CPU {} (APIC {}) no volvió de S3 en {} ms; el trampolín: {}",
                    indice,
                    apic_id,
                    LIMITE_SECUNDARIA_NS / 1_000_000,
                    trampolin::nombre_etapa(etapa)
                );
            }
            if !crate::reloj::atender_sincronizacion_tsc() {
                registros::pausa();
            }
        }
    }
}

// --- Petición -------------------------------------------------------------------------------

/// Reserva los contextos de cada CPU en línea. Una vez, en `energia::iniciar`,
/// con todas las CPU ya arrancadas.
pub fn iniciar() -> Result<(), Error> {
    if CONTEXTOS.esta_iniciada() {
        return Ok(());
    }
    let cantidad = percpu::cantidad();
    let mut contextos = Vec::new();
    contextos.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
    for indice in 0..cantidad {
        let datos = percpu::de(indice).ok_or(Error::EstadoIncorrecto)?;
        contextos.push(ContextoCpu {
            registros: UnsafeCell::new([0; 7]),
            datos,
            estado: UnsafeCell::new(EstadoCpu::default()),
            vectorial: UnsafeCell::new(AreaVectorial::nueva()?),
            estacionada: AtomicU64::new(0),
            reanudada: AtomicU64::new(0),
            fallo: AtomicU64::new(0),
            correcciones: AtomicU32::new(0),
        });
    }
    let _ = CONTEXTOS.iniciar(contextos);
    Ok(())
}

/// `true` si esta máquina puede suspender a RAM.
pub fn disponible() -> bool {
    aml::estado_reposo(ESTADO_S3).is_some()
        && CONTEXTOS.esta_iniciada()
        && crate::acpi::otras::facs().is_some()
        && trampolin::pagina_trampolin().is_some()
        && registros_acpi::listos()
}

/// Suelta `EN_CURSO` al salir, pase lo que pase, y con él termina la pausa
/// del respaldo de la memoria.
struct EnCurso;

impl Drop for EnCurso {
    fn drop(&mut self) {
        respaldo::reanudar();
        EN_CURSO.store(false, Ordering::Release);
    }
}

/// Prepara la memoria que está en un respaldo para que la máquina se detenga:
/// no se guarda nada más y vuelve lo de `procesos`, que tienen que correr
/// cuando el disco o el programa del respaldo ya no atienden.
pub(super) fn detener_respaldo(procesos: &[Arc<Proceso>]) -> Result<(), Error> {
    let pausa = respaldo::pausar().inspect_err(|e| {
        crate::error!("energía: el programa del respaldo no terminó de guardar lo que había tomado ({:?})", e);
    });
    let mut espacios = Vec::new();
    espacios.try_reserve_exact(procesos.len()).map_err(|_| Error::SinMemoria)?;
    espacios.extend(procesos.iter().map(|p| p.espacio().clone()));
    respaldo::traer_ahora(&espacios, PLAZO_TRAER_NS).inspect_err(|e| {
        crate::error!(
            "energía: no volvió toda la memoria guardada de los {} procesos que siguen corriendo ({:?}; {} KiB libres)",
            procesos.len(),
            e,
            crate::memoria::fisica::memoria_libre() / 1024
        );
    })?;
    pausa
}

/// Deshace lo hecho en el hilo antes de la secuencia: `_WAK` si corrió
/// `_PTS`, aparatos, alarma y aviso; y entrega `bits` a los programas.
fn deshacer(con_pts: bool, con_alarma: bool, bits: u32) {
    if con_pts && let Err(e) = aml::al_despertar(ESTADO_S3) {
        crate::error!("energía: _WAK(3) falló: {}", e);
    }
    crate::acpi::embebido::reanudar();
    eventos::armar_despertadores(ESTADO_S3, false);
    crate::aparatos::despertar::desarmar();
    if con_alarma && let Err(e) = crate::reloj::rtc::cancelar_alarma() {
        crate::aviso!("energía: no se pudo cancelar la alarma del reloj: {:?}", e);
    }
    eventos::terminar_aviso();
    eventos::entregar(bits);
    eventos::revisar_notificaciones();
}

/// Suspende la máquina (`estado` 3 = S3) y vuelve después de despertar.
/// `despertar_segundos` > 0 programa la alarma del reloj para despertar.
pub fn suspender(peticion: Suspension) -> Result<(), Error> {
    if peticion.estado == estado_suspension::REPOSO_ACTIVO
        || peticion.estado == estado_suspension::AUTOMATICA && reposo_activo::preferido()
    {
        return reposo_activo::suspender(peticion.despertar_segundos);
    }
    let peticion = if peticion.estado == estado_suspension::AUTOMATICA {
        Suspension { estado: u32::from(ESTADO_S3), ..peticion }
    } else {
        peticion
    };
    if peticion.estado != u32::from(ESTADO_S3) {
        return Err(Error::NoSoportado);
    }
    let (tipo_a, tipo_b) = aml::estado_reposo(ESTADO_S3).ok_or(Error::NoSoportado)?;
    if !disponible() {
        return Err(Error::NoSoportado);
    }
    if percpu::cantidad() > contextos().len() {
        crate::error!("energía: hay CPU en línea sin contexto de suspensión");
        return Err(Error::EstadoIncorrecto);
    }
    let alarma = peticion.despertar_segundos > 0;
    if alarma && crate::acpi::fadt::fadt().is_some_and(|f| f.rtc_fijo_no_despierta()) {
        return Err(Error::NoSoportado);
    }
    if EN_CURSO.swap(true, Ordering::AcqRel) {
        return Err(Error::Ocupado);
    }
    let _en_curso = EnCurso;
    if let Err(e) = eventos::procesos_suscritos().and_then(|p| detener_respaldo(&p)) {
        // La memoria sigue encendida en S3: lo que quede guardado o a medias
        // se resuelve al despertar. Solo puede demorar la conformidad.
        crate::aviso!("energía: se sigue con la suspensión con memoria sin traer de su respaldo ({:?})", e);
    }
    let generacion = GENERACION.fetch_add(1, Ordering::AcqRel) + 1;
    let excluido = crate::tareas::proceso_actual().map_or(0, |p| p.id());

    crate::info!("energía: suspensión a RAM pedida; aviso a los programas");
    match eventos::avisar_suspension(generacion, excluido) {
        Ok(()) => {}
        Err(SinConformidad::Vencido(nombres)) => {
            crate::error!(
                "energía: suspensión cancelada: no confirmaron en {} s: {:?}",
                eventos::PLAZO_CONFORMIDAD_NS / 1_000_000_000,
                nombres
            );
            deshacer(false, false, evento_energia::REANUDADO);
            return Err(Error::PlazoVencido);
        }
        Err(SinConformidad::Error(e)) => {
            crate::aviso!("energía: suspensión cancelada mientras se esperaba a los programas: {:?}", e);
            deshacer(false, false, evento_energia::REANUDADO);
            return Err(e);
        }
    }

    if alarma && let Err(e) = crate::reloj::rtc::programar_alarma(peticion.despertar_segundos) {
        crate::error!("energía: no se pudo programar la alarma del reloj: {:?}", e);
        deshacer(false, false, evento_energia::REANUDADO);
        return Err(e);
    }
    eventos::armar_despertadores(ESTADO_S3, true);
    crate::aparatos::despertar::armar(ESTADO_S3);
    if let Err(e) = aml::preparar_reposo(ESTADO_S3) {
        crate::error!("energía: _PTS(3) falló: {}; no se suspende", e);
        deshacer(false, alarma, evento_energia::REANUDADO);
        return Err(e.into());
    }
    crate::acpi::embebido::suspender();

    TIPOS_S3.store(u32::from(tipo_a) | (u32::from(tipo_b) << 8), Ordering::Relaxed);
    CON_ALARMA.store(alarma, Ordering::Relaxed);
    CAUSA.store(0, Ordering::Relaxed);
    *FALLO.lock() = None;
    *AVISO_MODO_ACPI.lock() = None;
    crate::info!("energía: entrando a S3 (SLP_TYP {}/{})", tipo_a, tipo_b);

    crate::cpu::ipi::llamar_en(&MascaraCpus::en_linea(), fase, generacion as usize, false);
    let _ = TERMINO.esperar_mientras(|| TERMINADA.load(Ordering::Acquire) < generacion, PLAZO_INFINITO, Interrumpible::No);

    let fallo = FALLO.lock().take();
    let causa = CAUSA.load(Ordering::Relaxed) as u16;
    let mut bits = evento_energia::REANUDADO;
    if fallo.is_none() && causa & registros_acpi::pm1::RTC != 0 {
        bits |= evento_energia::ALARMA_RELOJ;
    }
    deshacer(true, alarma, bits);

    if let Some(e) = AVISO_MODO_ACPI.lock().take() {
        crate::error!("energía: al despertar el firmware no volvió a modo ACPI ({:?}); no habrá eventos de ACPI", e);
    }
    for ctx in contextos() {
        let correcciones = ctx.correcciones.swap(0, Ordering::Relaxed);
        if correcciones != 0 {
            crate::aviso!(
                "energía: la CPU {} despertó con estado distinto y se corrigió:{}{}{}",
                ctx.datos.indice(),
                if correcciones & CORREGIDO_CR != 0 { " registros de control" } else { "" },
                if correcciones & CORREGIDO_MSR != 0 { " MSR" } else { "" },
                if correcciones & CORREGIDO_MTRR != 0 { " MTRR" } else { "" }
            );
        }
    }
    match fallo {
        None => {
            crate::info!(
                "energía: despertó de S3 (PM1 {:#06x}: {})",
                causa,
                if causa & registros_acpi::pm1::BOTON_ENCENDIDO != 0 {
                    "botón de encendido"
                } else if causa & registros_acpi::pm1::RTC != 0 {
                    "alarma del reloj"
                } else {
                    "otro aparato"
                }
            );
            Ok(())
        }
        Some(f) => {
            crate::error!("energía: no se suspendió: {:?}", f);
            Err(f.error())
        }
    }
}

// --- Instantánea de la hibernación (S4) -----------------------------------------------------

/// Turno exclusivo de suspensión o hibernación: mientras exista, nadie más
/// puede suspender ni hibernar.
pub(super) struct Turno(EnCurso);

/// Toma el turno, o `Ocupado` si hay una suspensión o hibernación en curso.
pub(super) fn tomar_turno() -> Result<Turno, Error> {
    if EN_CURSO.swap(true, Ordering::AcqRel) {
        return Err(Error::Ocupado);
    }
    Ok(Turno(EnCurso))
}

/// Nueva generación (para avisar a los programas y para la secuencia).
pub(super) fn nueva_generacion(_turno: &Turno) -> u64 {
    GENERACION.fetch_add(1, Ordering::AcqRel) + 1
}

/// Puede tomarse la instantánea: contextos de todas las CPU, trampolín para
/// despertar las secundarias y registros de ACPI.
pub(super) fn instantanea_disponible() -> bool {
    CONTEXTOS.esta_iniciada() && trampolin::pagina_trampolin().is_some() && registros_acpi::listos() && percpu::cantidad() <= contextos().len()
}

/// Cómo terminó la secuencia de la instantánea.
pub(super) enum FinInstantanea {
    /// Se tomó y la máquina sigue (las CPU volvieron sin dormir).
    Tomada,
    /// Esta vuelta es la del sistema restaurado desde la imagen.
    Restaurada { iommu: Option<Result<usize, Error>> },
}

/// Corre la secuencia de S3 en modo S4 con `generacion`: todas las CPU
/// guardan su estado y se estacionan, la de arranque corre los
/// participantes, copia los IOAPIC, anota el reloj y llama a
/// `hibernacion::tomar_instantanea` dentro de `nuvarok_energia_guardar_y_llamar`.
/// Si esa función vuelve, todo sigue como si no se hubiera dormido; si la
/// máquina se restaura desde la imagen, la misma secuencia sigue por el camino
/// de despertar de S3 (IOAPIC, reloj, IOMMU, participantes, modo ACPI,
/// secundarias) y esta función vuelve con `Restaurada`.
pub(super) fn secuencia_instantanea(_turno: &Turno, generacion: u64) -> Result<FinInstantanea, Error> {
    *FALLO.lock() = None;
    *AVISO_MODO_ACPI.lock() = None;
    *IOMMU_RESTAURADA.lock() = None;
    RESTAURADA.store(false, Ordering::Release);
    CON_ALARMA.store(false, Ordering::Relaxed);
    CAUSA.store(0, Ordering::Relaxed);
    MODO_S4.store(true, Ordering::Release);
    crate::cpu::ipi::llamar_en(&MascaraCpus::en_linea(), fase, generacion as usize, false);
    let _ = TERMINO.esperar_mientras(|| TERMINADA.load(Ordering::Acquire) < generacion, PLAZO_INFINITO, Interrumpible::No);
    MODO_S4.store(false, Ordering::Release);

    if let Some(e) = AVISO_MODO_ACPI.lock().take() {
        crate::error!("energía: al restaurar la imagen el firmware no volvió a modo ACPI ({:?}); no habrá eventos de ACPI", e);
    }
    for ctx in contextos() {
        let correcciones = ctx.correcciones.swap(0, Ordering::Relaxed);
        if correcciones != 0 {
            crate::info!(
                "energía: la CPU {} volvió con estado distinto y se corrigió:{}{}{}",
                ctx.datos.indice(),
                if correcciones & CORREGIDO_CR != 0 { " registros de control" } else { "" },
                if correcciones & CORREGIDO_MSR != 0 { " MSR" } else { "" },
                if correcciones & CORREGIDO_MTRR != 0 { " MTRR" } else { "" }
            );
        }
    }
    if RESTAURADA.load(Ordering::Acquire) {
        return Ok(FinInstantanea::Restaurada { iommu: IOMMU_RESTAURADA.lock().take() });
    }
    match FALLO.lock().take() {
        None => Ok(FinInstantanea::Tomada),
        Some(f) => {
            crate::error!("energía: no se tomó la instantánea: {:?}", f);
            Err(f.error())
        }
    }
}

/// Lo que el cargador necesita para saltar al núcleo restaurado, leído del
/// contexto de la CPU de arranque después de la instantánea: (entrada de 64
/// bits, dirección del contexto, CR3 sin PCID, ID de APIC).
pub(super) fn datos_reanudacion() -> Option<(u64, u64, u64, u32)> {
    let ctx = contextos().first()?;
    // SEGURIDAD: la CPU de arranque escribió su estado en la secuencia, que ya
    // terminó (adquirido sobre `TERMINADA`); nadie lo escribe ahora.
    let cr3 = unsafe { (*ctx.estado.get()).cr3 } & MASCARA_CR3;
    Some(((&raw const nuvarok_energia_reanudar_64) as u64, core::ptr::from_ref(ctx) as u64, cr3, ctx.datos.id_apic()))
}
