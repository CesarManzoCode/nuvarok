//! El reloj del anfitrión, para cuando el TSC no es invariante: el monotónico
//! sale de él en vez del HPET emulado, que sale de la máquina virtual en cada
//! lectura. `reloj` lo pide desde `elegir_fuente` y lo lee desde `sin_tsc`.

use core::sync::atomic::{AtomicI64, AtomicU8, Ordering, fence};

use super::{Tipo, hyperv, kvm, xen};
use crate::cpu::registros;

const NINGUNO: u8 = 0;
/// `struct pvclock_vcpu_time_info`, de KVM y de Xen.
const PVCLOCK: u8 = 1;
/// La página de TSC de referencia de Hyper-V.
pub(super) const HYPERV_PAGINA: u8 = 2;
/// El contador de referencia de Hyper-V (un MSR).
pub(super) const HYPERV_CONTADOR: u8 = 3;

static FUENTE: AtomicU8 = AtomicU8::new(NINGUNO);
/// Lo que hay que sumar al reloj del anfitrión para que dé el monotónico.
static DESFASE: AtomicI64 = AtomicI64::new(0);

/// Activa el reloj del anfitrión y lo hace seguir desde `ns`. `false` si este
/// anfitrión no da uno. Se repite al volver de S3.
pub fn iniciar(ns: i64) -> bool {
    FUENTE.store(NINGUNO, Ordering::Release);
    let fuente = match super::tipo() {
        Tipo::Kvm if kvm::iniciar_reloj() => PVCLOCK,
        Tipo::Xen if xen::iniciar_reloj() => PVCLOCK,
        Tipo::HyperV => hyperv::iniciar_reloj().unwrap_or(NINGUNO),
        _ => NINGUNO,
    };
    let Some(ahora) = leer(fuente) else { return false };
    DESFASE.store(ns.saturating_sub(ahora), Ordering::Release);
    FUENTE.store(fuente, Ordering::Release);
    crate::info!("reloj: el monotónico sale del reloj del anfitrión ({:?})", super::tipo());
    true
}

/// El monotónico según el anfitrión; `None` si no se usa su reloj.
pub fn nanosegundos() -> Option<i64> {
    leer(FUENTE.load(Ordering::Acquire)).map(|ns| ns.saturating_add(DESFASE.load(Ordering::Relaxed)))
}

fn leer(fuente: u8) -> Option<i64> {
    match fuente {
        PVCLOCK => {
            let estructura = match super::tipo() {
                Tipo::Kvm => kvm::pvclock_de_esta_cpu()?,
                _ => xen::pvclock()?,
            };
            // SEGURIDAD: es una estructura `pvclock` de 32 bytes, alineada, en
            // una página que no se libera.
            unsafe { leer_pvclock(estructura) }
        }
        HYPERV_PAGINA => hyperv::leer_pagina_tsc(),
        HYPERV_CONTADOR => hyperv::leer_contador(),
        _ => None,
    }
}

/// `pvclock`: versión (impar mientras el anfitrión escribe) en 0, TSC de la
/// marca en 8, tiempo del sistema en ns en 16, multiplicador en 24 y
/// desplazamiento en 28.
///
/// # Seguridad
/// `p` apunta a la estructura, legible y alineada a 8.
unsafe fn leer_pvclock(p: *const u8) -> Option<i64> {
    for _ in 0..10_000 {
        // SEGURIDAD: lo exige esta función; el anfitrión la cambia, de ahí lo volátil.
        let version = unsafe { p.cast::<u32>().read_volatile() };
        if version & 1 != 0 {
            registros::pausa();
            continue;
        }
        fence(Ordering::Acquire);
        // SEGURIDAD: igual que arriba, dentro de los 32 bytes.
        let (marca, sistema, multiplicador, desplazamiento) = unsafe {
            (
                p.add(8).cast::<u64>().read_volatile(),
                p.add(16).cast::<u64>().read_volatile(),
                p.add(24).cast::<u32>().read_volatile(),
                p.add(28).cast::<i8>().read_volatile(),
            )
        };
        let tsc = registros::leer_tsc();
        fence(Ordering::Acquire);
        // SEGURIDAD: igual que arriba.
        if unsafe { p.cast::<u32>().read_volatile() } != version {
            continue;
        }
        let pasado = tsc.saturating_sub(marca);
        let cuanto = u32::from(desplazamiento.unsigned_abs()).min(63);
        let pasado = if desplazamiento < 0 { pasado >> cuanto } else { pasado << cuanto };
        let ns = ((u128::from(pasado) * u128::from(multiplicador)) >> 32) as u64;
        return i64::try_from(sistema.wrapping_add(ns)).ok();
    }
    None
}
