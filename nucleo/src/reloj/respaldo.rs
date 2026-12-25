//! Monotónico sin TSC: para los procesadores cuyo TSC cambia de velocidad o se
//! para (los anteriores al TSC invariante) cuando tampoco hay un HPET de 64 bits.
//!
//! El contador de referencia (HPET de 32 bits o temporizador PM, que da la
//! vuelta cada 4.7 s) se extiende a 64 bits: cada lectura suma a lo acumulado lo
//! que avanzó desde la anterior. Vale mientras se lea al menos una vez por
//! vuelta, y de eso se encarga un temporizador.

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use super::Temporizador;
use super::tsc::Fuente;
use crate::cpu::registros::sin_interrupciones;

/// Cada cuánto se lee aunque nadie lo pida: menos que la vuelta más corta.
const PERIODO_NS: i64 = 1_000_000_000;
const HOLGURA_NS: u64 = 500_000_000;

static ACTIVO: AtomicBool = AtomicBool::new(false);
static ACUMULADO: AtomicU64 = AtomicU64::new(0);
/// Lo acumulado y el tiempo del instante en que empezó la cuenta.
static BASE: AtomicU64 = AtomicU64::new(0);
static BASE_NS: AtomicI64 = AtomicI64::new(0);
static REPASO: Temporizador = Temporizador::new();

pub(super) fn activo() -> bool {
    ACTIVO.load(Ordering::Acquire)
}

/// Empieza a contar en `ns`. `false` si no hay contador de referencia. Va con
/// una sola CPU en marcha (arranque o vuelta de S3).
pub(super) fn iniciar(ns: i64) -> bool {
    let Some(fuente) = Fuente::actual() else {
        ACTIVO.store(false, Ordering::Release);
        return false;
    };
    let ahora = fuente.leer();
    ACUMULADO.store(ahora, Ordering::Relaxed);
    BASE.store(ahora, Ordering::Relaxed);
    BASE_NS.store(ns, Ordering::Relaxed);
    ACTIVO.store(true, Ordering::Release);
    true
}

/// Arma la lectura periódica (con los temporizadores ya en marcha).
pub(super) fn vigilar() {
    if activo() && !REPASO.armado() {
        repasar(0);
    }
}

fn repasar(_dato: usize) {
    if activo() {
        REPASO.armar(nanosegundos().saturating_add(PERIODO_NS), HOLGURA_NS, repasar, 0);
    }
}

/// Tiempo transcurrido. Nunca retrocede, tampoco entre CPU.
pub(super) fn nanosegundos() -> i64 {
    let Some(fuente) = Fuente::actual() else {
        return BASE_NS.load(Ordering::Relaxed);
    };
    // Sin interrupciones entre las dos lecturas no puede pasar una vuelta entera.
    let total = sin_interrupciones(|| {
        let previo = ACUMULADO.load(Ordering::Acquire);
        let avance = fuente.leer().wrapping_sub(previo) & fuente.mascara();
        let nuevo = previo.wrapping_add(avance);
        ACUMULADO.fetch_max(nuevo, Ordering::AcqRel).max(nuevo)
    });
    let ticks = total.wrapping_sub(BASE.load(Ordering::Relaxed));
    let ns = i64::try_from(fuente.ticks_a_fs(ticks) / 1_000_000).unwrap_or(i64::MAX);
    BASE_NS.load(Ordering::Relaxed).saturating_add(ns)
}
