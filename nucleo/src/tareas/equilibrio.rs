//! Reparto de hilos entre CPU (I-010, sección 6).
//!
//! - **Al despertar** (`elegir_cpu`): la CPU anterior si está libre; si no,
//!   una CPU de un núcleo físico entero libre (todos sus hermanos SMT
//!   inactivos); si no, cualquier CPU libre (primero un hermano de la
//!   anterior); si no, la menos cargada (la anterior gana los empates). Un
//!   hilo de tiempo real va a una CPU que corra algo de menor prioridad.
//! - **Al quedar libre** (`robar`): la CPU toma un hilo listo de la más
//!   cargada.
//! - **Periódico** (`empujar`): una CPU con hilos esperando le pasa uno a una
//!   CPU libre (o a la menos cargada si la diferencia es de dos o más). El
//!   intervalo empieza en 4 ms y se duplica hasta 64 ms mientras no haya nada
//!   que mover.
//!
//! Solo se mueven hilos encolados, no diferidos, fuera de la CPU, permitidos
//! en el destino y con la caché fría (no corrieron en el último medio
//! milisegundo). Las dos colas se toman en orden de índice.

use core::sync::atomic::Ordering;

use super::cola::{self, ColaCpu};
use super::hilo::Hilo;
use super::planificador::{self, INACTIVAS, cola_de};
use crate::cpu::percpu;

/// Núcleo físico de la CPU `cpu`.
fn nucleo(cpu: usize) -> Option<u32> {
    cola_de(cpu).map(|cc| cc.nucleo.load(Ordering::Relaxed))
}

/// CPU que existen y tienen cola, en orden.
fn cpus() -> impl Iterator<Item = usize> {
    (0..percpu::cantidad()).filter(|&cpu| cola_de(cpu).is_some())
}

/// Todos los hermanos SMT de `cpu` (incluida) están inactivos.
fn nucleo_libre(cpu: usize) -> bool {
    let Some(n) = nucleo(cpu) else {
        return false;
    };
    cpus().filter(|&otra| nucleo(otra) == Some(n)).all(|otra| INACTIVAS.contiene(otra))
}

/// CPU donde encolar a `h` al despertarlo o reubicarlo.
pub(super) fn elegir_cpu(h: &Hilo) -> usize {
    let afinidad = h.afinidad();
    let previa = h.cpu();
    let permitida = |cpu: usize| afinidad.contiene(cpu) && cola_de(cpu).is_some();
    let previa_valida = previa < percpu::cantidad() && permitida(previa);

    let prioridad = h.prioridad();
    if planificador::es_tiempo_real(prioridad) {
        if previa_valida && planificador::corre_menor_que(previa, prioridad) {
            return previa;
        }
        let mejor = cpus()
            .filter(|&cpu| permitida(cpu))
            .filter(|&cpu| planificador::corre_menor_que(cpu, prioridad))
            .min_by_key(|&cpu| (!INACTIVAS.contiene(cpu), carga(cpu)));
        if let Some(cpu) = mejor {
            return cpu;
        }
    }

    if previa_valida && INACTIVAS.contiene(previa) {
        return previa;
    }
    if let Some(cpu) = cpus().find(|&cpu| permitida(cpu) && INACTIVAS.contiene(cpu) && nucleo_libre(cpu)) {
        return cpu;
    }
    let nucleo_previo = if previa_valida { nucleo(previa) } else { None };
    let libres = || cpus().filter(|&cpu| permitida(cpu) && INACTIVAS.contiene(cpu));
    if let Some(cpu) = libres().find(|&cpu| nucleo_previo.is_some() && nucleo(cpu) == nucleo_previo) {
        return cpu;
    }
    if let Some(cpu) = libres().next() {
        return cpu;
    }
    let mut elegida = if previa_valida { Some(previa) } else { None };
    for cpu in cpus().filter(|&cpu| permitida(cpu)) {
        match elegida {
            Some(e) if carga(e) <= carga(cpu) => {}
            _ => elegida = Some(cpu),
        }
    }
    elegida.unwrap_or_else(|| {
        // La afinidad siempre tiene alguna CPU en línea (se comprueba al
        // fijarla); si ninguna tiene cola todavía, la propia.
        percpu::indice()
    })
}

/// Carga de una CPU para comparar: ejecutables y promedio de carga.
fn carga(cpu: usize) -> (u32, u64) {
    cola_de(cpu).map_or((u32::MAX, u64::MAX), |cc| {
        (cc.ejecutables.load(Ordering::Relaxed), cc.carga.load(Ordering::Relaxed))
    })
}

/// Toma para `cc` (sin hilos listos) un hilo de la CPU más cargada.
/// Devuelve `true` si trajo alguno.
pub(super) fn robar(cc: &'static ColaCpu, ahora: u64) -> bool {
    let origen = cpus()
        .filter(|&cpu| cpu != cc.indice)
        .filter_map(|cpu| cola_de(cpu).map(|o| (cpu, o)))
        .filter(|(_, o)| o.listos.load(Ordering::Relaxed) > 0)
        .max_by_key(|(_, o)| (o.ejecutables.load(Ordering::Relaxed), o.carga.load(Ordering::Relaxed)))
        .map(|(_, o)| o);
    let Some(origen) = origen else {
        return false;
    };
    mover_uno(origen, cc, ahora)
}

/// Pasa un hilo de `cc` (que tiene hilos esperando) a una CPU libre o mucho
/// menos cargada.
pub(super) fn empujar(cc: &'static ColaCpu, ahora: u64) {
    let destino = cpus()
        .filter(|&cpu| cpu != cc.indice && INACTIVAS.contiene(cpu))
        .find_map(cola_de)
        .or_else(|| {
            let propia = cc.ejecutables.load(Ordering::Relaxed);
            cpus()
                .filter(|&cpu| cpu != cc.indice)
                .filter_map(cola_de)
                .filter(|d| d.ejecutables.load(Ordering::Relaxed).saturating_add(2) <= propia)
                .min_by_key(|d| (d.ejecutables.load(Ordering::Relaxed), d.carga.load(Ordering::Relaxed)))
        });
    let movido = destino.is_some_and(|d| mover_uno(cc, d, ahora));
    let mut cola = cc.cola.lock();
    cola.intervalo_equilibrio_ns = if movido {
        cola::EQUILIBRIO_MINIMO_NS
    } else {
        cola.intervalo_equilibrio_ns.saturating_mul(2).clamp(cola::EQUILIBRIO_MINIMO_NS, cola::EQUILIBRIO_MAXIMO_NS)
    };
}

/// Mueve un hilo migrable de `origen` a `destino`. Devuelve `true` si movió.
fn mover_uno(origen: &'static ColaCpu, destino: &'static ColaCpu, ahora: u64) -> bool {
    if origen.indice == destino.indice {
        return false;
    }
    let (mut co, cd) = planificador::bloquear_dos(origen, destino);
    let Some(mut cd) = cd else {
        return false;
    };
    let h = co.candidato_migrable(destino.indice, ahora, planificador::frio_tsc());
    if h.is_null() {
        return false;
    }
    planificador::mover_encolado(origen, &mut co, destino, &mut cd, h, ahora);
    true
}
