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
//! - **CPU desiguales** (`topologia::plana()` falso: núcleos de distinto
//!   rendimiento, varias cachés de último nivel, paquetes o nodos): las mismas
//!   tres decisiones, pero comparando la carga según lo que rinde cada CPU y
//!   prefiriendo, en orden, el nodo donde el hilo tiene su memoria, un núcleo
//!   entero libre, el núcleo que le conviene (el que más rinde; para la clase
//!   Inactivo, el que menos) y la caché más cercana. Un hilo que nunca corrió
//!   va al nodo menos cargado. Un núcleo rápido que queda sin nada trae al hilo
//!   que está ocupando uno lento (`traer_de_un_lento`).
//!
//! Solo se mueven hilos encolados, no diferidos, fuera de la CPU, permitidos
//! en el destino y con la caché fría (no corrieron en el último medio
//! milisegundo). Las dos colas se toman en orden de índice.

use core::sync::atomic::Ordering;

use super::cola::{self, ColaCpu};
use super::hilo::Hilo;
use super::planificador::{self, INACTIVAS, cola_de};
use super::prioridad::{Banda, Prioridad};
use super::topologia::{self, CAPACIDAD_MAXIMA};
use crate::cpu::percpu;
use crate::memoria::nodos::{self, Politica};

/// Diferencias de capacidad menores que esto no cambian la elección: la que
/// publica el procesador se mueve sola con la temperatura.
const GRANO_CAPACIDAD: u32 = CAPACIDAD_MAXIMA / 8;
/// Uso (de 1024) desde el que vale la pena traer a un núcleo rápido lo que
/// corre en uno lento.
const USO_PARA_TRAER: u32 = 512;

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
            .min_by_key(|&cpu| (!INACTIVAS.contiene(cpu), castigo(cpu, prioridad), carga(cpu)));
        if let Some(cpu) = mejor {
            return cpu;
        }
    }

    if !topologia::plana() {
        return elegir_entre_desiguales(h, prioridad, previa_valida.then_some(previa), permitida);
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

/// Cuánto se aleja la CPU de la que le conviene a un hilo de esa prioridad:
/// 0 la mejor. Siempre 0 si todas rinden igual.
fn castigo(cpu: usize, prioridad: Prioridad) -> u32 {
    if !topologia::desigual() {
        return 0;
    }
    let capacidad = topologia::capacidad(cpu);
    if prioridad.banda == Banda::Inactiva {
        capacidad / GRANO_CAPACIDAD
    } else {
        (CAPACIDAD_MAXIMA - capacidad.min(CAPACIDAD_MAXIMA)) / GRANO_CAPACIDAD
    }
}

/// Todos los hermanos de `cpu` están inactivos, sin recorrer las demás CPU.
fn hermanas_libres(cpu: usize) -> bool {
    topologia::hermanas(cpu).all(|otra| INACTIVAS.contiene(otra))
}

/// Carga corregida por lo que rinde la CPU: la misma cola tarda el doble en un
/// núcleo que rinde la mitad.
fn carga_real(cpu: usize) -> (u64, u64) {
    let (ejecutables, promedio) = carga(cpu);
    let capacidad = u64::from(topologia::capacidad(cpu).max(1));
    let escalar = |v: u64| v.saturating_mul(u64::from(CAPACIDAD_MAXIMA)) / capacidad;
    // En dieciseisavos: con enteros, 1 hilo en un núcleo a 3/4 parecería 1.
    (escalar(u64::from(ejecutables) * 16), escalar(promedio))
}

/// Nodos donde le conviene correr a `h`: los de su política, o el de su CPU
/// anterior; si nunca corrió, el menos cargado.
fn nodos_preferidos(h: &Hilo, previa: Option<usize>, permitida: impl Fn(usize) -> bool) -> u64 {
    if !nodos::varios() {
        return u64::MAX;
    }
    if let Politica::Preferir(m) | Politica::Atar(m) = h.politica() {
        return m;
    }
    let propio = previa.map(nodos::de_cpu);
    if let Some(n) = propio
        && h.cambios.load(Ordering::Relaxed) != 0
    {
        return 1 << n;
    }
    let mut cargas = [(0u64, 0u64); nodos::MAX_NODOS];
    for cpu in cpus().filter(|&cpu| permitida(cpu)) {
        if let Some((suma, cuantas)) = cargas.get_mut(nodos::de_cpu(cpu)) {
            *suma += u64::from(carga(cpu).0);
            *cuantas += 1;
        }
    }
    let menor = cargas
        .iter()
        .enumerate()
        .filter(|(_, (_, cuantas))| *cuantas != 0)
        .min_by_key(|&(n, &(suma, cuantas))| (suma * 256 / cuantas, Some(n) != propio));
    menor.map_or(u64::MAX, |(n, _)| 1 << n)
}

/// `elegir_cpu` cuando las CPU no son equivalentes.
fn elegir_entre_desiguales(
    h: &Hilo,
    prioridad: Prioridad,
    previa: Option<usize>,
    permitida: impl Fn(usize) -> bool,
) -> usize {
    let preferidos = nodos_preferidos(h, previa, &permitida);
    let en_su_nodo = |cpu: usize| preferidos & (1 << nodos::de_cpu(cpu)) != 0;
    // Lo común y barato: su CPU anterior está libre y le sirve.
    if let Some(p) = previa
        && INACTIVAS.contiene(p)
        && en_su_nodo(p)
        && castigo(p, prioridad) == 0
    {
        return p;
    }
    let lejos = |cpu: usize| previa.map_or(0, |p| topologia::lejania(p, cpu));
    let libre = cpus().filter(|&cpu| permitida(cpu) && INACTIVAS.contiene(cpu)).min_by_key(|&cpu| {
        (
            !en_su_nodo(cpu),
            !hermanas_libres(cpu),
            castigo(cpu, prioridad),
            lejos(cpu),
            u32::MAX - topologia::preferencia(cpu),
            Some(cpu) != previa,
        )
    });
    if let Some(cpu) = libre {
        return cpu;
    }
    // Ninguna libre: la menos cargada; salir de la caché cuesta medio hilo y
    // salir del nodo, uno.
    cpus()
        .filter(|&cpu| permitida(cpu))
        .min_by_key(|&cpu| {
            let (ejecutables, promedio) = carga_real(cpu);
            let lejos = lejos(cpu);
            let extra = if !en_su_nodo(cpu) || lejos >= 4 { 16 } else if lejos > 2 { 8 } else { 0 };
            (ejecutables.saturating_add(extra), promedio, Some(cpu) != previa)
        })
        .unwrap_or_else(percpu::indice)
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
    if !topologia::plana() {
        return robar_entre_desiguales(cc, ahora);
    }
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

/// `robar` cuando las CPU no son equivalentes: primero dentro de la misma
/// caché, después en el nodo y al final en cualquiera.
fn robar_entre_desiguales(cc: &'static ColaCpu, ahora: u64) -> bool {
    let cercania = |cpu: usize| match topologia::lejania(cc.indice, cpu) {
        0..=2 => 2u8,
        3 => 1,
        _ => 0,
    };
    let origen = cpus()
        .filter(|&cpu| cpu != cc.indice)
        .filter_map(cola_de)
        .filter(|o| o.listos.load(Ordering::Relaxed) > 0)
        .max_by_key(|o| (cercania(o.indice), carga_real(o.indice)));
    if origen.is_some_and(|o| mover_uno(o, cc, ahora)) {
        return true;
    }
    if topologia::desigual() {
        traer_de_un_lento(cc.indice);
    }
    false
}

/// Esta CPU quedó sin nada: si es claramente más rápida que otra que lleva un
/// rato ocupada, le pide que suelte a su hilo, que al salir elige CPU otra vez.
/// Lo que ya corre no está en ninguna cola y no se puede robar.
fn traer_de_un_lento(cpu: usize) {
    if !hermanas_libres(cpu) {
        return;
    }
    let propia = topologia::capacidad(cpu);
    let lenta = cpus()
        .filter(|&o| topologia::capacidad(o).saturating_add(GRANO_CAPACIDAD) < propia && !INACTIVAS.contiene(o))
        .filter_map(cola_de)
        .filter(|o| Prioridad::decodificar(o.prioridad_actual.load(Ordering::Relaxed)).banda == Banda::Justa)
        .filter(|o| o.utilizacion.load(Ordering::Relaxed) >= USO_PARA_TRAER)
        .max_by_key(|o| o.utilizacion.load(Ordering::Relaxed));
    if let Some(o) = lenta
        && !o.soltar_actual.swap(true, Ordering::AcqRel)
    {
        planificador::pedir_reprogramar(o.indice);
    }
}

/// `cc` tiene que soltar a `h`, que corre en ella, porque hay libre un núcleo
/// claramente más rápido que le está permitido.
pub(super) fn conviene_soltar(cc: &ColaCpu, h: &Hilo) -> bool {
    if h.prioridad().banda != Banda::Justa {
        return false;
    }
    let propia = topologia::capacidad(cc.indice);
    let afinidad = h.afinidad();
    let mejor = |cpu: usize| topologia::capacidad(cpu) > propia.saturating_add(GRANO_CAPACIDAD);
    cpus().any(|cpu| mejor(cpu) && afinidad.contiene(cpu) && INACTIVAS.contiene(cpu) && hermanas_libres(cpu))
}

/// A dónde empujar cuando las CPU no son equivalentes.
fn destino_entre_desiguales(cc: &'static ColaCpu) -> Option<&'static ColaCpu> {
    let otras = || cpus().filter(|&cpu| cpu != cc.indice);
    let lejos = |cpu: usize| topologia::lejania(cc.indice, cpu);
    let normal = Prioridad { banda: Banda::Justa, nivel: 0, peso: 0 };
    let libre = otras()
        .filter(|&cpu| INACTIVAS.contiene(cpu))
        .min_by_key(|&cpu| (!hermanas_libres(cpu), castigo(cpu, normal), lejos(cpu)));
    // Al menos dos hilos de diferencia, contados según lo que rinde cada una.
    let propia = carga_real(cc.indice).0;
    libre
        .or_else(|| {
            otras().filter(|&cpu| carga_real(cpu).0.saturating_add(32) <= propia).min_by_key(|&cpu| (carga_real(cpu), lejos(cpu)))
        })
        .and_then(cola_de)
}

/// Pasa un hilo de `cc` (que tiene hilos esperando) a una CPU libre o mucho
/// menos cargada.
pub(super) fn empujar(cc: &'static ColaCpu, ahora: u64) {
    let destino = if topologia::plana() { destino_entre_iguales(cc) } else { destino_entre_desiguales(cc) };
    let movido = destino.is_some_and(|d| mover_uno(cc, d, ahora));
    let mut cola = cc.cola.lock();
    cola.intervalo_equilibrio_ns = if movido {
        cola::EQUILIBRIO_MINIMO_NS
    } else {
        cola.intervalo_equilibrio_ns.saturating_mul(2).clamp(cola::EQUILIBRIO_MINIMO_NS, cola::EQUILIBRIO_MAXIMO_NS)
    };
}

fn destino_entre_iguales(cc: &'static ColaCpu) -> Option<&'static ColaCpu> {
    cpus()
        .filter(|&cpu| cpu != cc.indice && INACTIVAS.contiene(cpu))
        .find_map(cola_de)
        .or_else(|| {
            let propia = cc.ejecutables.load(Ordering::Relaxed);
            cpus()
                .filter(|&cpu| cpu != cc.indice)
                .filter_map(cola_de)
                .filter(|d| d.ejecutables.load(Ordering::Relaxed).saturating_add(2) <= propia)
                .min_by_key(|d| (d.ejecutables.load(Ordering::Relaxed), d.carga.load(Ordering::Relaxed)))
        })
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
