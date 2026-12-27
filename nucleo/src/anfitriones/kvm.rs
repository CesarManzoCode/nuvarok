//! KVM: el reloj de anfitrión (`kvmclock`) y el fin de interrupción sin salir
//! de la máquina virtual (`PV EOI`).
//!
//! `async-pf` no se usa: avisa de una página del huésped que el anfitrión tiene
//! que traer de disco para que se corra otro hilo mientras; pide un camino de
//! fallo de página propio en el despacho y solo sirve con un anfitrión que
//! pagine al huésped.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::cpu::{self, MAX_CPUS, msr, percpu};
use crate::memoria::{self, DirFisica, PAGINA, fisica::Zona};

const MSR_SYSTEM_TIME_NEW: u32 = 0x4b56_4d01;
const MSR_PV_EOI_EN: u32 = 0x4b56_4d04;
/// Bits de EAX en la hoja base + 1.
const CARACTERISTICA_RELOJ: u32 = 1 << 3;
const CARACTERISTICA_PV_EOI: u32 = 1 << 6;

/// Cada CPU tiene un tramo de 64 bytes: su estructura `pvclock` (32) y la
/// palabra de `PV EOI` (en el byte 32).
const TRAMO: usize = 64;
const EOI_EN_TRAMO: usize = 32;

/// Dirección física de los tramos; 0, sin reservar.
static TRAMOS: AtomicU64 = AtomicU64::new(0);
static PV_EOI: AtomicBool = AtomicBool::new(false);
static RELOJ: AtomicBool = AtomicBool::new(false);

fn caracteristica(bit: u32) -> bool {
    super::hoja(1).is_some_and(|h| h.eax & bit != 0)
}

fn tramos() -> Option<u64> {
    let ya = TRAMOS.load(Ordering::Acquire);
    if ya != 0 {
        return Some(ya);
    }
    let paginas = (MAX_CPUS * TRAMO).div_ceil(PAGINA as usize);
    let base = match memoria::fisica::reservar_contiguas(paginas, Zona::Normal, PAGINA) {
        Ok(base) => base,
        Err(e) => {
            crate::error!("anfitrión: sin memoria para el reloj y el fin de interrupción de KVM: {:?}", e);
            return None;
        }
    };
    // SEGURIDAD: `paginas` contiguas recién reservadas, en el mapa directo.
    unsafe { core::ptr::write_bytes(memoria::fisica_a_virtual(base), 0, paginas * PAGINA as usize) };
    match TRAMOS.compare_exchange(0, base.0, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Some(base.0),
        Err(otro) => {
            memoria::fisica::liberar_contiguas(base, paginas);
            Some(otro)
        }
    }
}

fn tramo_de(indice: usize) -> Option<u64> {
    let base = TRAMOS.load(Ordering::Acquire);
    (base != 0 && indice < MAX_CPUS).then(|| base + (indice * TRAMO) as u64)
}

/// Registra en esta CPU su estructura de reloj. `false` sin `kvmclock`.
pub(super) fn iniciar_reloj() -> bool {
    if !caracteristica(CARACTERISTICA_RELOJ) || tramos().is_none() {
        return false;
    }
    if !registrar_reloj() {
        return false;
    }
    RELOJ.store(true, Ordering::Release);
    true
}

fn registrar_reloj() -> bool {
    let Some(tramo) = tramo_de(percpu::indice()) else { return false };
    // SEGURIDAD: el tramo es de esta CPU y no se libera: el anfitrión escribe
    // en él desde ahora.
    unsafe { msr::escribir_aqui(MSR_SYSTEM_TIME_NEW, tramo | 1) }
}

/// La estructura `pvclock` de esta CPU, para leer el reloj.
pub(super) fn pvclock_de_esta_cpu() -> Option<*const u8> {
    tramo_de(percpu::indice()).map(|t| memoria::fisica_a_virtual(DirFisica(t)).cast_const())
}

pub(super) fn iniciar_cpu() {
    if RELOJ.load(Ordering::Acquire) {
        registrar_reloj();
    }
    if !caracteristica(CARACTERISTICA_PV_EOI) || tramos().is_none() {
        return;
    }
    if let Some(tramo) = tramo_de(percpu::indice()) {
        // SEGURIDAD: la palabra es de esta CPU y no se libera.
        if unsafe { msr::escribir_aqui(MSR_PV_EOI_EN, (tramo + EOI_EN_TRAMO as u64) | 1) } {
            PV_EOI.store(true, Ordering::Release);
        }
    }
}

/// `true` si el anfitrión dijo que la interrupción en curso no necesita escribir
/// el EOI. Se llama desde un manejador, con las interrupciones apagadas.
#[inline]
pub fn fin_de_interrupcion_ahorrado() -> bool {
    if !PV_EOI.load(Ordering::Relaxed) {
        return false;
    }
    let Some(tramo) = tramo_de(cpu::percpu::indice()) else { return false };
    let palabra = memoria::fisica_a_virtual(DirFisica(tramo + EOI_EN_TRAMO as u64)).cast::<AtomicU32>();
    // SEGURIDAD: palabra alineada de un tramo que no se libera; solo la tocan
    // esta CPU y el anfitrión mientras ella está fuera.
    let palabra = unsafe { &*palabra };
    palabra.load(Ordering::Relaxed) & 1 != 0 && palabra.fetch_and(!1, Ordering::AcqRel) & 1 != 0
}
