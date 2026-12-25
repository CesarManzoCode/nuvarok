//! Numeración de los TLB de los invitados en cada CPU (ASID en AMD, VPID en
//! Intel) y qué máquina corrió por última vez en ella.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::cpu::{MAX_CPUS, PorCpu};

/// Numeración de una CPU. Solo la toca su propia CPU con interrupciones apagadas.
struct Numeracion {
    siguiente_asid: AtomicU32,
    generacion_asid: AtomicU64,
    /// La generación de ASID cambió y el TLB de la CPU todavía no se vació
    /// entero con una entrada al invitado.
    vaciado_pendiente: AtomicBool,
    /// Identificador de la última máquina que corrió en esta CPU (para IBPB).
    ultima_maquina: AtomicU64,
}

impl Numeracion {
    const INICIAL: Numeracion = Numeracion {
        siguiente_asid: AtomicU32::new(1),
        generacion_asid: AtomicU64::new(1),
        vaciado_pendiente: AtomicBool::new(true),
        ultima_maquina: AtomicU64::new(0),
    };
}

static CPUS: PorCpu<Numeracion> = PorCpu([const { Numeracion::INICIAL }; MAX_CPUS]);

/// Empieza de cero en `cpu`: al arrancar (o al volver de una suspensión) el
/// TLB puede tener entradas con números de antes; generación nueva y vaciado
/// completo en la primera entrada.
pub fn renovar(cpu: usize) {
    let datos = &CPUS.0[cpu];
    datos.generacion_asid.fetch_add(1, Ordering::Relaxed);
    datos.siguiente_asid.store(1, Ordering::Relaxed);
    datos.vaciado_pendiente.store(true, Ordering::Relaxed);
}

/// ASID asignado a un procesador virtual en una CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asid {
    /// Índice de la CPU + 1 (0 = ninguno).
    pub cpu: u32,
    pub generacion: u64,
    pub asid: u32,
}

/// Devuelve un ASID válido en la CPU `cpu` para quien tenía `previo`, y si
/// hay que vaciar todo el TLB de la CPU antes de usarlo. Uno nuevo se entrega
/// si `previo` es de otra CPU, de otra generación o si `nuevo` lo pide. Al
/// agotarse la numeración empieza una generación nueva; ningún ASID se
/// repite dentro de una generación, y hasta que una entrada ocurre con el TLB
/// vaciado entero (`vaciado_hecho`) todos piden vaciarlo. Con interrupciones
/// apagadas, en la CPU `cpu`.
pub fn asid_para(cpu: usize, previo: Asid, nuevo: bool, asids: u32) -> (Asid, bool) {
    let datos = &CPUS.0[cpu];
    let mut generacion = datos.generacion_asid.load(Ordering::Relaxed);
    let cpu_mas_uno = cpu as u32 + 1;
    if nuevo || previo.cpu != cpu_mas_uno || previo.generacion != generacion || previo.asid == 0 {
        let mut siguiente = datos.siguiente_asid.load(Ordering::Relaxed);
        if siguiente >= asids {
            generacion += 1;
            datos.generacion_asid.store(generacion, Ordering::Relaxed);
            datos.vaciado_pendiente.store(true, Ordering::Relaxed);
            siguiente = 1;
        }
        datos.siguiente_asid.store(siguiente + 1, Ordering::Relaxed);
        let asid = Asid { cpu: cpu_mas_uno, generacion, asid: siguiente };
        return (asid, datos.vaciado_pendiente.load(Ordering::Relaxed));
    }
    (previo, datos.vaciado_pendiente.load(Ordering::Relaxed))
}

/// El invitado entró en la CPU `cpu` con el TLB vaciado completo.
pub fn vaciado_hecho(cpu: usize) {
    CPUS.0[cpu].vaciado_pendiente.store(false, Ordering::Relaxed);
}

/// Anota que `maquina` corre en la CPU `cpu`. Devuelve `true` si antes corrió
/// otra (hay que aplicar la barrera de predicción entre invitados).
pub fn cambiar_maquina(cpu: usize, maquina: u64) -> bool {
    let anterior = CPUS.0[cpu].ultima_maquina.swap(maquina, Ordering::Relaxed);
    anterior != 0 && anterior != maquina
}
