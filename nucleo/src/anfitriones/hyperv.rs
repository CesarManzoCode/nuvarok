//! Hyper-V (TLFS): la identificación del huésped, la página de hiperllamadas,
//! el SynIC de la CPU 0 con el SINT de los mensajes de VMBus, las dos
//! hiperllamadas que VMBus necesita y el tiempo de referencia. El protocolo de
//! VMBus es del módulo `ctl-buses-hv-vmbus`.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};

use comun::llamadas::Error;

use super::{Tipo, reloj};
use crate::aparatos::InterrupcionUsuario;
use crate::cpu::{MarcoInterrupcion, interrupciones, msr, registros};
use crate::memoria::{self, DirFisica};
use crate::sinc::{Candado, Una};

const MSR_IDENTIDAD: u32 = 0x4000_0000;
const MSR_HIPERLLAMADAS: u32 = 0x4000_0001;
const MSR_INDICE_VP: u32 = 0x4000_0002;
const MSR_CONTADOR: u32 = 0x4000_0020;
const MSR_PAGINA_TSC: u32 = 0x4000_0021;
const MSR_FRECUENCIA_TSC: u32 = 0x4000_0022;
const MSR_SCONTROL: u32 = 0x4000_0080;
const MSR_SIEFP: u32 = 0x4000_0082;
const MSR_SIMP: u32 = 0x4000_0083;
const MSR_EOM: u32 = 0x4000_0084;
const MSR_SINT0: u32 = 0x4000_0090;
/// El SINT de los mensajes de VMBus.
const SINT: u32 = 2;

/// Privilegios, en EAX de la hoja base + 3.
const PUEDE_CONTADOR: u32 = 1 << 1;
const PUEDE_SYNIC: u32 = 1 << 2;
const PUEDE_HIPERLLAMADAS: u32 = 1 << 5;
const PUEDE_INDICE_VP: u32 = 1 << 6;
const PUEDE_PAGINA_TSC: u32 = 1 << 9;
const PUEDE_FRECUENCIAS: u32 = 1 << 11;
/// En EDX de la misma hoja.
const HAY_FRECUENCIAS: u32 = 1 << 8;

/// Identidad del huésped que pide la TLFS: bit 63 (sistema de código abierto),
/// tipo de sistema 0x7F (sin asignar) y versión 1.
const IDENTIDAD: u64 = (1 << 63) | (0x7F << 56) | (1 << 16);

const HV_PUBLICAR_MENSAJE: u32 = 0x005C;
const HV_SENALAR_SUCESO: u32 = 0x005D;
pub const MAX_ENTRADA: usize = 256;

#[derive(Clone, Copy)]
struct Paginas {
    mensajes: DirFisica,
    sucesos: DirFisica,
    vector: u8,
}

static PAGINAS: Una<Paginas> = Una::new();
/// La página de entrada de las hiperllamadas; una a la vez.
static ENTRADA: Candado<Option<DirFisica>> = Candado::new(None);
static INTERRUPCION: Candado<Option<Arc<InterrupcionUsuario>>> = Candado::new(None);
static LISTAS: AtomicBool = AtomicBool::new(false);
static PAGINA_TSC: AtomicU64 = AtomicU64::new(0);

fn privilegios() -> u32 {
    super::hoja(3).map_or(0, |h| h.eax)
}

pub(super) fn frecuencia_tsc() -> Option<u64> {
    let hoja = super::hoja(3)?;
    if hoja.eax & PUEDE_FRECUENCIAS == 0 || hoja.edx & HAY_FRECUENCIAS == 0 {
        return None;
    }
    msr::leer_aqui(MSR_FRECUENCIA_TSC).filter(|&hz| hz != 0)
}

/// Activa el tiempo de referencia: la página de TSC si la hay, o el contador.
pub(super) fn iniciar_reloj() -> Option<u8> {
    let privilegios = privilegios();
    if privilegios & PUEDE_PAGINA_TSC != 0 {
        let mut fisica = PAGINA_TSC.load(Ordering::Acquire);
        if fisica == 0 {
            fisica = super::pagina_para_anfitrion().ok()?.0.0;
            PAGINA_TSC.store(fisica, Ordering::Release);
        }
        let antes = msr::leer_aqui(MSR_PAGINA_TSC)?;
        // SEGURIDAD: la página es del núcleo para siempre; el anfitrión escribe en ella.
        if unsafe { msr::escribir_aqui(MSR_PAGINA_TSC, (antes & 0xFFE) | fisica | 1) } {
            return Some(reloj::HYPERV_PAGINA);
        }
    }
    (privilegios & PUEDE_CONTADOR != 0).then_some(reloj::HYPERV_CONTADOR)
}

/// El contador de referencia va en unidades de 100 ns.
pub(super) fn leer_contador() -> Option<i64> {
    i64::try_from(msr::leer_aqui(MSR_CONTADOR)?.saturating_mul(100)).ok()
}

/// La página: secuencia (0 = no vale), hueco, escala en 8 y desplazamiento en 16.
pub(super) fn leer_pagina_tsc() -> Option<i64> {
    let fisica = PAGINA_TSC.load(Ordering::Acquire);
    if fisica == 0 {
        return None;
    }
    let p = memoria::fisica_a_virtual(DirFisica(fisica)).cast_const();
    for _ in 0..10_000 {
        // SEGURIDAD: página alineada que no se libera; la cambia el anfitrión.
        let secuencia = unsafe { p.cast::<u32>().read_volatile() };
        if secuencia == 0 {
            return leer_contador();
        }
        fence(Ordering::Acquire);
        // SEGURIDAD: igual que arriba.
        let (escala, desplazamiento) =
            unsafe { (p.add(8).cast::<u64>().read_volatile(), p.add(16).cast::<i64>().read_volatile()) };
        let tsc = registros::leer_tsc();
        fence(Ordering::Acquire);
        // SEGURIDAD: igual que arriba.
        if unsafe { p.cast::<u32>().read_volatile() } != secuencia {
            continue;
        }
        let cientos = ((u128::from(tsc) * u128::from(escala)) >> 64) as u64;
        return i64::try_from(cientos.wrapping_add_signed(desplazamiento).saturating_mul(100)).ok();
    }
    None
}

fn atender(_: &mut MarcoInterrupcion, _: usize) {
    let interrupcion = INTERRUPCION.lock().clone();
    if let Some(i) = interrupcion {
        i.disparar();
    }
}

fn reservar_paginas() -> Result<Paginas, Error> {
    if let Some(p) = PAGINAS.intentar_obtener() {
        return Ok(*p);
    }
    let (mensajes, _) = super::pagina_para_anfitrion()?;
    let (sucesos, _) = super::pagina_para_anfitrion()?;
    let vector = interrupciones::reservar_vector()?;
    interrupciones::registrar(vector, atender, 0)?;
    let paginas = Paginas { mensajes, sucesos, vector };
    let _ = PAGINAS.iniciar(paginas);
    PAGINAS.intentar_obtener().copied().ok_or(Error::EstadoIncorrecto)
}

/// Lee un MSR de la CPU 0 y lo escribe con lo que devuelva `cambiar`.
fn cambiar_msr(registro: u32, cambiar: impl FnOnce(u64) -> u64) -> Result<(), Error> {
    let antes = msr::leer(0, registro)?;
    msr::escribir(0, registro, cambiar(antes))
}

/// Lo que se entrega al módulo de VMBus.
pub struct Synic {
    pub interrupcion: Arc<InterrupcionUsuario>,
    pub mensajes: DirFisica,
    pub sucesos: DirFisica,
    /// Índice de procesador virtual de la CPU 0, a la que VMBus debe avisar.
    pub vp: u32,
}

/// Prepara Hyper-V para VMBus. Se repite al volver de S3 y si el servicio
/// vuelve a arrancar.
pub fn iniciar() -> Result<Synic, Error> {
    if super::tipo() != Tipo::HyperV {
        return Err(Error::NoSoportado);
    }
    let necesarios = PUEDE_SYNIC | PUEDE_HIPERLLAMADAS | PUEDE_INDICE_VP;
    if privilegios() & necesarios != necesarios {
        crate::error!("anfitrión: Hyper-V no concede el SynIC o las hiperllamadas ({:#x})", privilegios());
        return Err(Error::NoSoportado);
    }
    let paginas = reservar_paginas()?;
    if ENTRADA.lock().is_none() {
        let (fisica, _) = super::pagina_para_anfitrion()?;
        ENTRADA.lock().get_or_insert(fisica);
    }
    let codigo = super::pagina_hiperllamadas().ok_or(Error::Interno)?;

    msr::escribir(0, MSR_IDENTIDAD, IDENTIDAD)?;
    cambiar_msr(MSR_HIPERLLAMADAS, |v| if v & 1 != 0 { v } else { (v & 0xFFE) | codigo.0 | 1 })?;
    let puesta = msr::leer(0, MSR_HIPERLLAMADAS)?;
    if puesta & 1 == 0 || puesta & !0xFFF != codigo.0 {
        crate::error!("anfitrión: Hyper-V no puso la página de hiperllamadas ({:#x})", puesta);
        return Err(Error::Hardware);
    }
    LISTAS.store(true, Ordering::Release);

    let interrupcion = InterrupcionUsuario::del_anfitrion(0);
    let vieja = INTERRUPCION.lock().replace(interrupcion.clone());
    drop(vieja);
    cambiar_msr(MSR_SIMP, |v| (v & 0xFFE) | paginas.mensajes.0 | 1)?;
    cambiar_msr(MSR_SIEFP, |v| (v & 0xFFE) | paginas.sucesos.0 | 1)?;
    // Vector en 7:0; sin máscara (16), sin EOI automático (17) ni sondeo (18).
    cambiar_msr(MSR_SINT0 + SINT, |v| (v & !(0xFF | (0b111 << 16))) | u64::from(paginas.vector))?;
    cambiar_msr(MSR_SCONTROL, |v| v | 1)?;
    let vp = msr::leer(0, MSR_INDICE_VP)?;
    Ok(Synic {
        interrupcion,
        mensajes: paginas.mensajes,
        sucesos: paginas.sucesos,
        vp: u32::try_from(vp).map_err(|_| Error::Hardware)?,
    })
}

/// `HvCallPostMessage` o `HvCallSignalEvent` con `datos` como entrada. Devuelve
/// el estado de la hiperllamada (0 = bien).
pub fn llamar(codigo: u32, datos: &[u8]) -> Result<u64, Error> {
    if !matches!(codigo, HV_PUBLICAR_MENSAJE | HV_SENALAR_SUCESO) || datos.len() > MAX_ENTRADA {
        return Err(Error::ArgumentoInvalido);
    }
    if !LISTAS.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    let guarda = ENTRADA.lock();
    let entrada = (*guarda).ok_or(Error::EstadoIncorrecto)?;
    let pagina = memoria::fisica_a_virtual(entrada);
    // SEGURIDAD: página propia de 4 KiB, y `datos` cabe; el candado la reserva.
    unsafe {
        core::ptr::write_bytes(pagina, 0, MAX_ENTRADA);
        core::ptr::copy_nonoverlapping(datos.as_ptr(), pagina, datos.len());
    }
    let estado: u64;
    // SEGURIDAD: la página de hiperllamadas está puesta (`LISTAS`); estas dos
    // hiperllamadas solo leen la entrada. Convención: RCX código, RDX entrada,
    // R8 salida, resultado en RAX.
    unsafe {
        core::arch::asm!(
            "call {pagina}",
            pagina = sym super::nuvarok_anfitrion_pagina,
            inout("rcx") u64::from(codigo) => _,
            inout("rdx") entrada.0 => _,
            inout("r8") 0u64 => _,
            lateout("rax") estado,
            lateout("r9") _,
            lateout("r10") _,
            lateout("r11") _,
        );
    }
    drop(guarda);
    Ok(estado & 0xFFFF)
}

/// Fin de mensaje del SynIC de la CPU 0, para que entregue el siguiente.
pub fn fin_de_mensaje() -> Result<(), Error> {
    if !LISTAS.load(Ordering::Acquire) {
        return Err(Error::EstadoIncorrecto);
    }
    msr::escribir(0, MSR_EOM, 0)
}
