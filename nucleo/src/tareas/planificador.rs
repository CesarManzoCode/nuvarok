//! Planificador por CPU (I-010).
//!
//! Cada CPU tiene su `ColaCpu` (ver `cola`) y su hilo inactivo. No hay tic
//! periódico: el temporizador de reparto de cada CPU se arma solo cuando
//! hace falta (al fin de la rebanada si hay con quién competir, al fin del
//! turno rotativo, del presupuesto de tiempo real o de la cuota del grupo, y
//! para el equilibrio periódico) y su disparo solo marca la reprogramación,
//! que se atiende al volver a usuario, en un punto de preferencia o en el
//! bucle inactivo. El núcleo no se expropia a sí mismo.
//!
//! # Bloqueo y despertar
//! `preparar_bloqueo` marca al hilo actual `BLOQUEADO` (con su `planif`
//! tomado); `bloquear` lo saca de la CPU si sigue así. `despertar` (con
//! `planif` tomado) lo pasa a listo: si todavía es el actual de su CPU, solo
//! vuelve a `CORRIENDO`; si quedó en salida diferida, se reactiva; si no,
//! elige CPU y lo encola. Nunca se encola en otra CPU un hilo cuyo contexto
//! no terminó de guardarse (`en_cpu`).
//!
//! # Orden de candados
//! herencia → `Hilo::planif` → colas de listos (por índice de CPU) →
//! cola de temporizadores. `planificar` corre con interrupciones apagadas y
//! suelta la cola antes de cambiar de contexto.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

use comun::llamadas::{Error, PLAZO_INFINITO, RegistrosGenerales};

use super::cola::{self, ColaCpu, Donde, LIMITE_TIEMPO_REAL_NS, PERIODO_TIEMPO_REAL_NS};
use super::contabilidad::{self, Modo};
use super::equilibrio;
use super::topologia;
use super::espera::ColaEspera;
use super::herencia;
use super::hilo::{self, Hilo};
use super::prioridad::{Banda, Parametros, Prioridad};
use super::depuracion;
use crate::sinc::rcu;
use crate::cpu::contexto;
use crate::cpu::registros::{self, msr};
use crate::cpu::{MAX_CPUS, MascaraCpus, caracteristicas, gdt, ipi, percpu};
use crate::memoria::Espacio;
use crate::sinc::GuardaCandado;

/// Colas de cada CPU (se crean en `iniciar_cpu`).
static COLAS: [AtomicPtr<ColaCpu>; MAX_CPUS] = [const { AtomicPtr::new(ptr::null_mut()) }; MAX_CPUS];

/// Espacio que sostiene cada CPU en `Local::espacio` (nulo si ninguno). Solo
/// se compara, nunca se sigue: sirve para saber si a un espacio ya solo lo
/// sostienen CPU ociosas.
static ESPACIOS: [AtomicPtr<Espacio>; MAX_CPUS] = [const { AtomicPtr::new(ptr::null_mut()) }; MAX_CPUS];

/// CPU que corren su hilo inactivo.
pub(super) static INACTIVAS: MascaraCpus = MascaraCpus::vacia();

/// Hilos muertos que esperan al recolector (lista enlazada por
/// `Hilo::siguiente_muerto`).
static MUERTOS: AtomicPtr<Hilo> = AtomicPtr::new(ptr::null_mut());
/// Donde duerme el recolector.
pub(super) static RECOLECCION: ColaEspera = ColaEspera::nueva();

/// Holgura del temporizador de reparto.
const HOLGURA_REPARTO_NS: u64 = 20_000;
/// Un hilo que corrió hace menos de esto tiene la caché caliente y no se mueve.
const CACHE_CALIENTE_NS: u64 = 500_000;

/// Cola de la CPU `cpu`, si ya se creó.
pub(super) fn cola_de(cpu: usize) -> Option<&'static ColaCpu> {
    let p = COLAS.get(cpu)?.load(Ordering::Acquire);
    // SEGURIDAD: las colas se crean una vez y nunca se liberan.
    unsafe { p.as_ref() }
}

/// Cola de la CPU que ejecuta.
pub(super) fn cola_actual() -> &'static ColaCpu {
    cola_de(percpu::indice()).expect("tareas: esta CPU no tiene cola de planificación (falta tareas::iniciar_cpu)")
}

/// Toma la cola en la que está `h` (comprobando que no se movió mientras).
fn bloquear_cola_de(h: &Hilo) -> (&'static ColaCpu, GuardaCandado<'static, cola::Cola>) {
    loop {
        let cpu = h.cpu();
        let cc = cola_de(cpu).expect("tareas: un hilo apunta a una CPU sin cola");
        let guarda = cc.cola.lock();
        if h.cpu() == cpu {
            return (cc, guarda);
        }
    }
}

/// Toma dos colas en orden de índice. Si son la misma, la segunda es `None`.
pub(super) fn bloquear_dos(
    a: &'static ColaCpu,
    b: &'static ColaCpu,
) -> (GuardaCandado<'static, cola::Cola>, Option<GuardaCandado<'static, cola::Cola>>) {
    if a.indice == b.indice {
        return (a.cola.lock(), None);
    }
    if a.indice < b.indice {
        let ga = a.cola.lock();
        let gb = b.cola.lock();
        (ga, Some(gb))
    } else {
        let gb = b.cola.lock();
        let ga = a.cola.lock();
        (ga, Some(gb))
    }
}

/// Hilo actual como puntero crudo (nulo si no hay o si la CPU aún no puede
/// decirlo).
pub(super) fn actual_crudo() -> *const Hilo {
    if percpu::id_para_candado() == u32::MAX {
        return ptr::null();
    }
    percpu::actual().hilo_actual().load(Ordering::Acquire).cast_const().cast()
}

fn ent<'a>(h: *const Hilo) -> &'a mut cola::Entidad {
    // SEGURIDAD: quien llama tiene el candado de la cola del hilo o su
    // `planif` con el hilo fuera de toda cola (contrato de `entidad_de`).
    unsafe { cola::entidad_de(h) }
}

/// Pide replanificar en `cpu` (en esta CPU solo marca; en otra, una IPI si
/// no estaba ya marcada).
pub(super) fn pedir_reprogramar(cpu: usize) {
    let Some(datos) = percpu::de(cpu) else {
        return;
    };
    if cpu == percpu::indice() {
        datos.reprogramar_pendiente().store(true, Ordering::Release);
    } else if !datos.reprogramar_pendiente().load(Ordering::Acquire) {
        ipi::reprogramar(cpu);
    }
}

// --- Consultas -----------------------------------------------------------------

/// Hilos listos esperando CPU en `cpu`.
pub fn hilos_listos(cpu: usize) -> u32 {
    cola_de(cpu).map_or(0, |cc| cc.listos.load(Ordering::Relaxed))
}

/// Utilización promedio de `cpu` (0..=1024), con decaimiento (PELT).
pub fn utilizacion(cpu: usize) -> u32 {
    let Some(cc) = cola_de(cpu) else {
        return 0;
    };
    let promedio = u64::from(cc.utilizacion.load(Ordering::Relaxed));
    if cc.util_ocupada.load(Ordering::Relaxed) {
        return promedio.min(1024) as u32;
    }
    // CPU dormida: se decae sin despertarla.
    let desde = cc.util_desde_ns.load(Ordering::Relaxed);
    let ahora = crate::reloj::monotonico().max(0) as u64;
    super::estadistica::decaido(promedio, desde, ahora).min(1024) as u32
}

/// `cpu` corre su hilo inactivo.
pub(crate) fn inactiva(cpu: usize) -> bool {
    INACTIVAS.contiene(cpu)
}

/// Latencia de despertar a correr en `cpu`: percentiles 50, 90, 99 y máximo, en ns.
pub fn latencias(cpu: usize) -> [u64; 4] {
    cola_de(cpu).map_or([0; 4], |cc| cc.latencias.percentiles())
}

/// Fija cuánto tiempo real puede correr cada CPU por segundo mientras haya
/// otros hilos esperando (`None` = sin límite). Por omisión, 950 ms.
pub fn fijar_limite_tiempo_real(limite_ns: Option<u64>) -> Result<(), Error> {
    let valor = match limite_ns {
        None => u64::MAX,
        Some(ns) if ns > 0 && ns <= PERIODO_TIEMPO_REAL_NS => ns,
        Some(_) => return Err(Error::FueraDeRango),
    };
    LIMITE_TIEMPO_REAL_NS.store(valor, Ordering::Relaxed);
    Ok(())
}

// --- Arranque ----------------------------------------------------------------------

/// Crea la cola y el hilo inactivo de esta CPU.
pub(super) fn iniciar_cpu() -> Result<(), Error> {
    let indice = percpu::indice();
    let nucleo = topologia::registrar_esta_cpu().nucleo;
    let cc = Box::new(ColaCpu::nueva(indice, nucleo));
    let cc: &'static ColaCpu = Box::leak(cc);
    let inactivo = Hilo::construir(super::proceso_nucleo(), "inactivo", true, super::PAGINAS_PILA)?;
    inactivo.guardar_afinidad(&MascaraCpus::solo(indice).instantanea());
    inactivo.fijar_cpu(indice);
    inactivo.preparar_sin_cola(entrada_inactivo, 0);
    let crudo = Arc::into_raw(inactivo);
    cc.cola.lock().inactivo = crudo;
    if COLAS[indice]
        .compare_exchange(ptr::null_mut(), ptr::from_ref(cc).cast_mut(), Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        panic!("tareas: iniciar_cpu se llamó dos veces en la CPU {indice}");
    }
    Ok(())
}

fn entrada_inactivo(_: usize) {
    bucle_inactivo()
}

/// Empieza a planificar en esta CPU: abandona el contexto de arranque y
/// corre lo que haya (al menos el hilo inactivo).
pub(super) fn comenzar() -> ! {
    registros::deshabilitar_interrupciones();
    let cc = cola_actual();
    let ahora = registros::leer_tsc();
    let (siguiente, inactivo) = {
        let mut cola = cc.cola.lock();
        cola.actualizar(cc, ahora);
        let siguiente = cola.elegir();
        despues_de_elegir(cc, &mut cola, siguiente, ahora);
        (siguiente, cola.inactivo)
    };
    {
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cc.local() };
        local.anterior = ptr::null();
        local.marca = ahora;
        local.modo = if siguiente == inactivo { Modo::Inactiva } else { Modo::Nucleo };
    }
    entrar_a(cc, siguiente);
    // SEGURIDAD: `siguiente` tiene un contexto válido y no corre en otra CPU
    // (acaba de elegirse aquí); el contexto de arranque se descarta. CR4.CET y
    // `PL0_SSP` (si hay pila sombra) ya están puestos (`activar_en_esta_cpu`,
    // `entrar_a`): aquí se enciende la pila sombra del núcleo de esta CPU.
    unsafe { contexto::cambiar_primero((*siguiente).contexto()) }
}

// --- Bloqueo y despertar -----------------------------------------------------------

/// Marca al hilo actual como bloqueado (paso 1 de dormir).
pub(crate) fn preparar_bloqueo() {
    let h = actual_crudo();
    assert!(!h.is_null(), "tareas: preparar_bloqueo sin hilo actual");
    // SEGURIDAD: hilo actual, vivo.
    let h = unsafe { &*h };
    let _p = h.planif.lock();
    assert!(
        h.estado_interno() == hilo::estado::CORRIENDO,
        "tareas: preparar_bloqueo de un hilo que no está corriendo"
    );
    h.fijar_estado(hilo::estado::BLOQUEADO);
}

/// Deshace `preparar_bloqueo` (la espera terminó sin dormir).
pub(crate) fn anular_bloqueo() {
    // SEGURIDAD: hilo actual, vivo.
    let h = unsafe { &*actual_crudo() };
    let _p = h.planif.lock();
    h.cambiar_estado(hilo::estado::BLOQUEADO, hilo::estado::CORRIENDO);
}

/// Duerme el hilo actual si sigue marcado como bloqueado (paso 2).
pub fn bloquear() {
    assert!(rcu::lectores_en_esta_cpu() == 0, "tareas: se quiso dormir dentro de una lectura RCU");
    let desde = crate::medicion::muestreo::ahora();
    let estado = registros::apagar_interrupciones();
    planificar(Salida::Dormir);
    crate::medicion::muestreo::tras_esperar(desde);
    registros::restaurar_interrupciones(estado);
}

/// Cede la CPU a los iguales que esperan.
pub fn ceder() {
    let estado = registros::apagar_interrupciones();
    planificar(Salida::Ceder);
    registros::restaurar_interrupciones(estado);
}

/// Atiende una reprogramación pendiente. Las operaciones largas del núcleo
/// lo llaman cada tanto. No hace nada dentro de una lectura RCU.
pub fn punto_de_preferencia() {
    if actual_crudo().is_null() || rcu::lectores_en_esta_cpu() != 0 {
        return;
    }
    if !percpu::actual().reprogramar_pendiente().load(Ordering::Acquire) {
        return;
    }
    let estado = registros::apagar_interrupciones();
    planificar(Salida::Volver);
    registros::restaurar_interrupciones(estado);
}

/// Replanifica ya, con interrupciones apagadas (vuelta a usuario).
pub(super) fn reprogramar_ahora() {
    planificar(Salida::Volver);
}

/// Despierta un hilo bloqueado. Devuelve `true` si lo despertó.
pub fn despertar(h: &Arc<Hilo>) -> bool {
    despertar_crudo(Arc::as_ptr(h))
}

/// Como `despertar`, con un puntero a un hilo vivo.
pub(crate) fn despertar_crudo(h: *const Hilo) -> bool {
    // SEGURIDAD: quien llama garantiza que el hilo vive (lo sostiene o lo
    // protege el candado de la cola de espera en la que está).
    let h = unsafe { &*h };
    let _p = h.planif.lock();
    if h.estado_interno() != hilo::estado::BLOQUEADO {
        return false;
    }
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::PLANIFICADOR, crate::medicion::traza::tipo::DESPERTAR, h.id(), 0);
    let ahora = registros::leer_tsc();
    let (cc, mut cola) = bloquear_cola_de(h);
    let crudo = ptr::from_ref(h);
    if cola.actual == crudo {
        h.fijar_estado(hilo::estado::CORRIENDO);
        return true;
    }
    if h.en_cola.load(Ordering::Acquire) {
        // Salida diferida: sigue en el árbol.
        cola.actualizar(cc, ahora);
        cola.reactivar_diferido(crudo, ahora);
        revisar_expropiacion(cc, &mut cola, crudo);
        cc.publicar(&cola);
        return true;
    }
    // Si su contexto todavía se está guardando en su CPU, se queda en ella
    // (siempre es seguro); si no puede, se espera a que termine de salir.
    let (dc, mut cola) = if h.en_cpu.load(Ordering::Acquire) && h.afinidad().contiene(cc.indice) {
        (cc, cola)
    } else {
        drop(cola);
        while h.en_cpu.load(Ordering::Acquire) {
            registros::pausa();
        }
        let destino = equilibrio::elegir_cpu(h);
        let dc = cola_de(destino).expect("tareas: se eligió una CPU sin cola");
        (dc, dc.cola.lock())
    };
    let destino = dc.indice;
    h.fijar_cpu(destino);
    cola.actualizar(dc, ahora);
    cola.encolar(crudo, ahora, true);
    revisar_expropiacion(dc, &mut cola, crudo);
    dc.publicar(&cola);
    true
}

/// Tras encolar `h` en `cc`: si debe correr ya, o si la CPU necesita armar
/// su temporizador de reparto, pide replanificar allí.
fn revisar_expropiacion(cc: &ColaCpu, cola: &mut cola::Cola, h: *const Hilo) {
    if cola.debe_expropiar(h) || cola.listos() == 1 {
        pedir_reprogramar(cc.indice);
    }
}

/// Pone en marcha un hilo recién arrancado: toma su referencia de
/// planificación y lo encola.
pub(super) fn poner_en_marcha(h: &Arc<Hilo>) {
    let crudo = Arc::into_raw(h.clone());
    {
        let _p = h.planif.lock();
        h.fijar_estado(hilo::estado::BLOQUEADO);
    }
    let despertado = despertar_crudo(crudo);
    assert!(despertado, "tareas: no se pudo poner en marcha un hilo nuevo");
}

/// Muere el hilo actual (ya hizo `preparar_muerte`).
pub(super) fn morir() -> ! {
    registros::deshabilitar_interrupciones();
    planificar(Salida::Morir);
    unreachable!("tareas: un hilo muerto volvió a correr");
}

// --- Parámetros ----------------------------------------------------------------------

/// Aplica a la entidad los parámetros efectivos que salen de `planif`.
/// Devuelve `true` si la prioridad efectiva cambió.
fn aplicar_efectivos(h: &Hilo, p: &hilo::Planif) -> bool {
    let nuevos = p.efectivos(h.proceso().grupo().factor_peso());
    let (cc, mut cola) = bloquear_cola_de(h);
    let crudo = ptr::from_ref(h);
    let en = ent(crudo);
    let vigentes = en.pendientes.unwrap_or(en.efectivos);
    if vigentes == nuevos {
        return false;
    }
    let ahora = registros::leer_tsc();
    match en.donde {
        Donde::Actual => {
            en.pendientes = Some(nuevos);
            pedir_reprogramar(cc.indice);
        }
        Donde::Justa | Donde::Inactiva | Donde::TiempoReal => {
            let diferido = en.diferido;
            cola.actualizar(cc, ahora);
            cola.desencolar(crudo);
            ent(crudo).cargar(nuevos);
            if !diferido {
                cola.encolar(crudo, ahora, false);
                revisar_expropiacion(cc, &mut cola, crudo);
            }
            cc.publicar(&cola);
        }
        Donde::Fuera => ent(crudo).cargar(nuevos),
    }
    let cambio = vigentes.prioridad != nuevos.prioridad;
    h.publicar_prioridad(nuevos.prioridad);
    cambio
}

/// Cambia los parámetros propios de un hilo.
pub(super) fn cambiar_parametros(h: &Hilo, base: Parametros) {
    let llave = herencia::llave();
    {
        let mut p = h.planif.lock();
        p.base = base;
        aplicar_efectivos(h, &p);
    }
    herencia::prioridad_cambiada(&llave, h);
}

/// Vuelve a calcular la prioridad de un hilo (cambió el peso de su grupo).
pub(super) fn recalcular(h: &Hilo) {
    if h.estado_interno() == hilo::estado::MUERTO {
        return;
    }
    let llave = herencia::llave();
    {
        let p = h.planif.lock();
        aplicar_efectivos(h, &p);
    }
    herencia::prioridad_cambiada(&llave, h);
}

/// Fija la prioridad donada por herencia (con la llave de herencia tomada).
/// Devuelve `true` si la prioridad efectiva cambió.
pub(super) fn fijar_donada(h: &Hilo, donada: Option<Prioridad>) -> bool {
    let mut p = h.planif.lock();
    if p.donada == donada {
        return false;
    }
    p.donada = donada;
    aplicar_efectivos(h, &p)
}

/// Cambia la afinidad de un hilo; lo mueve si su CPU dejó de estar permitida.
pub(super) fn fijar_afinidad(h: &Hilo, palabras: &[u64; MAX_CPUS / 64]) -> Result<(), Error> {
    let alguna = (0..percpu::cantidad()).any(|cpu| palabras[cpu / 64] & (1 << (cpu % 64)) != 0 && cola_de(cpu).is_some());
    if !alguna {
        return Err(Error::ArgumentoInvalido);
    }
    let _p = h.planif.lock();
    h.guardar_afinidad(palabras);
    let crudo = ptr::from_ref(h);
    let (cc, mut cola) = bloquear_cola_de(h);
    if h.afinidad().contiene(cc.indice) {
        return Ok(());
    }
    match ent(crudo).donde {
        Donde::Actual => pedir_reprogramar(cc.indice),
        Donde::Justa | Donde::Inactiva | Donde::TiempoReal => {
            let diferido = ent(crudo).diferido;
            let ahora = registros::leer_tsc();
            cola.actualizar(cc, ahora);
            cola.desencolar(crudo);
            cc.publicar(&cola);
            drop(cola);
            if !diferido {
                // Listo y fuera de toda cola: con `planif` tomado nadie más lo toca.
                h.fijar_estado(hilo::estado::LISTO);
                encolar_en_otra(h, ahora);
            }
        }
        Donde::Fuera => {}
    }
    Ok(())
}

/// Encola en la CPU que elija el equilibrio un hilo listo que está fuera de
/// toda cola (con su `planif` tomado).
fn encolar_en_otra(h: &Hilo, ahora: u64) {
    let destino = equilibrio::elegir_cpu(h);
    let dc = cola_de(destino).expect("tareas: se eligió una CPU sin cola");
    let mut cola = dc.cola.lock();
    h.fijar_cpu(destino);
    let crudo = ptr::from_ref(h);
    cola.actualizar(dc, ahora);
    cola.encolar(crudo, ahora, false);
    revisar_expropiacion(dc, &mut cola, crudo);
    dc.publicar(&cola);
}

// --- El planificador -----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Salida {
    /// Sigue listo (reprogramación).
    Volver,
    /// Sigue listo, detrás de sus iguales.
    Ceder,
    /// Se duerme (si sigue bloqueado).
    Dormir,
    /// Muere.
    Morir,
}

/// Elige qué corre ahora en esta CPU y cambia a ello. Con interrupciones
/// apagadas; vuelve (salvo al morir) cuando el hilo vuelve a correr.
fn planificar(salida: Salida) {
    let cc = cola_actual();
    let previo = actual_crudo();
    assert!(!previo.is_null(), "tareas: planificar sin hilo actual");
    // SEGURIDAD: hilo actual, vivo.
    let p = unsafe { &*previo };
    rcu::quieto();
    percpu::actual().reprogramar_pendiente().store(false, Ordering::Release);

    let guarda_planif = matches!(salida, Salida::Dormir | Salida::Morir).then(|| p.planif.lock());
    if salida == Salida::Dormir && p.estado_interno() != hilo::estado::BLOQUEADO {
        return;
    }
    let ahora = registros::leer_tsc();
    let mut cola = cc.cola.lock();
    cola.actualizar(cc, ahora);
    let es_inactivo = previo == cola.inactivo;
    if !es_inactivo {
        match salida {
            Salida::Dormir => cola.dormir_actual(previo),
            Salida::Morir => {
                cola.sacar_actual(previo);
                p.fijar_estado(hilo::estado::MUERTO);
            }
            Salida::Volver | Salida::Ceder => {
                // Un núcleo más rápido quedó libre (solo con núcleos desiguales).
                let soltar = topologia::desigual()
                    && cc.soltar_actual.swap(false, Ordering::AcqRel)
                    && equilibrio::conviene_soltar(cc, p);
                if p.afinidad().contiene(cc.indice) && !soltar {
                    cola.devolver_actual(previo, ahora, salida == Salida::Ceder);
                } else {
                    // Ya no puede correr aquí: se reubica al terminar el cambio.
                    cola.sacar_actual(previo);
                    p.fijar_estado(hilo::estado::LISTO);
                    p.migrar.store(true, Ordering::Release);
                }
            }
        }
        ent(previo).ultimo_fin_tsc = ahora;
    }
    drop(guarda_planif);
    cola.actual = ptr::null();
    cc.publicar(&cola);

    // Equilibrio: robar si no queda nada; empujar cada tanto.
    let robar = cola.listos() == 0;
    let empujar = !robar && cc_tiempo_de_equilibrar(&mut cola, ahora);
    if robar || empujar {
        drop(cola);
        if robar {
            equilibrio::robar(cc, ahora);
        } else {
            equilibrio::empujar(cc, ahora);
        }
        cola = cc.cola.lock();
    }

    let siguiente = cola.elegir();
    let inactivo = cola.inactivo;
    despues_de_elegir(cc, &mut cola, siguiente, ahora);
    drop(cola);

    if siguiente != previo {
        let entra_inactivo = siguiente == inactivo;
        if es_inactivo {
            crate::energia::al_empezar_trabajo();
        }
        cambiar(cc, previo, siguiente, entra_inactivo, ahora);
    }
    soltar_espacios_pendientes();
}

/// ¿Toca el equilibrio periódico? Avanza el próximo instante.
fn cc_tiempo_de_equilibrar(cola: &mut cola::Cola, ahora_tsc: u64) -> bool {
    let ahora = crate::reloj::instante_de_tsc(ahora_tsc).max(0) as u64;
    if ahora < cola.proximo_equilibrio_ns {
        return false;
    }
    let intervalo = cola.intervalo_equilibrio_ns.clamp(cola::EQUILIBRIO_MINIMO_NS, cola::EQUILIBRIO_MAXIMO_NS);
    cola.proximo_equilibrio_ns = ahora.saturating_add(intervalo);
    true
}

/// Lo que se hace tras elegir: latencia, CPU inactiva, prioridad publicada
/// y temporizador de reparto.
fn despues_de_elegir(cc: &ColaCpu, cola: &mut cola::Cola, siguiente: *const Hilo, ahora: u64) {
    if siguiente == cola.inactivo {
        INACTIVAS.poner(cc.indice);
        cc.prioridad_actual.store(0, Ordering::Relaxed);
    } else {
        INACTIVAS.quitar(cc.indice);
        let en = ent(siguiente);
        if en.sello_listo != 0 {
            let espera = ahora.wrapping_sub(en.sello_listo);
            if (espera as i64) >= 0 {
                cc.latencias.registrar(crate::reloj::tsc_a_ns(espera));
            }
            en.sello_listo = 0;
        }
        cc.prioridad_actual.store(en.efectivos.prioridad.codificar(), Ordering::Relaxed);
    }
    cc.publicar(cola);
    let ahora_ns = crate::reloj::instante_de_tsc(ahora);
    let mut limite = cola.limite_de_turno(ahora_ns);
    if cola.listos() > 0 && cola.proximo_equilibrio_ns != 0 {
        let equilibrio = i64::try_from(cola.proximo_equilibrio_ns).unwrap_or(i64::MAX);
        limite = Some(limite.map_or(equilibrio, |l| l.min(equilibrio)));
    }
    match limite {
        Some(plazo) => {
            if cola.reparto != plazo {
                cola.reparto = plazo;
                cc.reparto.armar(plazo, HOLGURA_REPARTO_NS, al_vencer_reparto, 0);
            }
        }
        None => {
            if cola.reparto != PLAZO_INFINITO {
                cola.reparto = PLAZO_INFINITO;
                cc.reparto.cancelar();
            }
        }
    }
}

/// Disparo del temporizador de reparto (en interrupción, en su CPU).
fn al_vencer_reparto(_: usize) {
    if let Some(cc) = cola_de(percpu::indice()) {
        // El plazo ya pasó: que el próximo `planificar` lo vuelva a armar.
        if let Some(mut cola) = cc.cola.try_lock() {
            cola.reparto = PLAZO_INFINITO;
        }
    }
    percpu::actual().reprogramar_pendiente().store(true, Ordering::Release);
}

/// Cambia de `previo` a `siguiente` en esta CPU (interrupciones apagadas,
/// sin candados). Vuelve cuando `previo` vuelve a correr.
fn cambiar(cc: &ColaCpu, previo: *const Hilo, siguiente: *const Hilo, entra_inactivo: bool, ahora: u64) {
    // SEGURIDAD: ambos son hilos vivos de esta CPU; `previo` es el actual.
    let (p, s) = unsafe { (&*previo, &*siguiente) };
    {
        // SEGURIDAD: esta CPU, interrupciones apagadas, referencia única.
        let local = unsafe { cc.local() };
        local.anterior = previo;
        let es_inactivo_p = local.modo == Modo::Inactiva;
        let modo_nuevo = if entra_inactivo { Modo::Inactiva } else { Modo::Nucleo };
        contabilidad::transicion(cc, local, (!es_inactivo_p).then_some(p), modo_nuevo, ahora);
        if !p.es_del_nucleo() {
            // Lo que queda cargado en la CPU se anota aunque el hilo haya
            // muerto: con esto decide `entrar_a` qué le falta al siguiente
            // (E-240).
            local.fs = registros::leer_msr(msr::FS_BASE);
            local.gs = registros::leer_msr(msr::KERNEL_GS_BASE);
            // `avisos::huesped` cambia de raíz al entrar y salir del huésped:
            // la cargada es la que corresponde al estado de ahora.
            local.espacio_huesped = p.huesped().en_huesped();
            p.huesped().al_sacar_de_cpu();
        }
        if !p.es_del_nucleo() && p.estado_interno() != hilo::estado::MUERTO {
            p.fs_base().store(local.fs, Ordering::Release);
            p.gs_base().store(local.gs, Ordering::Release);
            // SEGURIDAD: hilo actual, interrupciones apagadas; su estado
            // vectorial está en los registros (se cargó al entrar).
            unsafe { p.area_vectorial().guardar() };
            local.vectorial_de = previo;
            p.ultima_cpu_vectorial.store(cc.indice as u32, Ordering::Release);
            p.cet().guardar_de_cpu();
        }
        if p.estado_interno() == hilo::estado::MUERTO && local.vectorial_de == previo {
            local.vectorial_de = ptr::null();
        }
    }
    s.cambios.fetch_add(1, Ordering::Relaxed);
    crate::medicion::contar(crate::medicion::Contador::CambiosContexto);
    crate::fallos::vigilante::latido();
    crate::medicion::al_cambiar_hilo(p.id(), s.id());
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::PLANIFICADOR, crate::medicion::traza::tipo::CAMBIO_DE_HILO, s.id(), 0);
    entrar_a(cc, siguiente);
    // Canarios al pie de las pilas del núcleo: la del que sale, la del que
    // entra y las IST de esta CPU (`seguridad::canario`).
    crate::seguridad::canario::comprobar_al_cambiar(p, s);
    // SEGURIDAD: `previo` es el hilo actual (su contexto es escribible);
    // `siguiente` tiene un contexto válido y no corre en ninguna CPU (si
    // estuvo en otra, `en_cpu` se limpió antes de que pudiera elegirse);
    // su pila es del núcleo, mapeada en todos los espacios.
    unsafe { contexto::cambiar(p.contexto(), s.contexto()) };
    finalizar_cambio();
}

/// Carga en esta CPU lo que necesita `siguiente` para correr: pila del
/// núcleo, hilo actual y, si es de usuario, espacio, FS/GS, estado
/// vectorial, puertos y SSBD.
fn entrar_a(cc: &ColaCpu, siguiente: *const Hilo) {
    // SEGURIDAD: hilo vivo elegido en esta CPU.
    let s = unsafe { &*siguiente };
    percpu::fijar_pila_nucleo(s.tope_pila());
    // Testigo de su pila sombra del núcleo: lo usan las entradas desde usuario.
    crate::cpu::pila_sombra::fijar_pl0(s.pila_nucleo().token_sombra());
    percpu::actual().hilo_actual().store(siguiente.cast_mut().cast(), Ordering::Release);
    if s.es_del_nucleo() {
        return;
    }
    s.cet().cargar_en_cpu();
    // SEGURIDAD: esta CPU, interrupciones apagadas, referencia única.
    let local = unsafe { cc.local() };
    let proceso = s.proceso();
    let espacio = proceso.espacio();
    let huesped = s.huesped().en_huesped();
    let mismo = local.espacio.as_ref().is_some_and(|e| Arc::ptr_eq(e, espacio));
    if !mismo || local.espacio_huesped != huesped {
        espacio.activar_en_esta_cpu(huesped);
        if let Some(viejo) = local.espacio.take() {
            if Arc::ptr_eq(&viejo, espacio) {
                drop(viejo);
            } else {
                viejo.desactivar_en_esta_cpu();
                caracteristicas::barrera_prediccion();
                // Soltarlo puede liberar el espacio: se hace con
                // interrupciones habilitadas (`soltar_espacios_pendientes`).
                assert!(local.soltar.is_none(), "tareas: dos espacios pendientes de soltar en una CPU");
                local.soltar = Some(viejo);
            }
        }
        ESPACIOS[cc.indice].store(Arc::as_ptr(espacio).cast_mut(), Ordering::Release);
        local.espacio = Some(espacio.clone());
        local.espacio_huesped = huesped;
    }
    let fs = s.fs_base().load(Ordering::Acquire);
    let gs = s.gs_base().load(Ordering::Acquire);
    if fs != local.fs {
        // SEGURIDAD: valor canónico guardado de este hilo (o validado al escribirlo).
        unsafe { registros::escribir_msr(msr::FS_BASE, fs) };
        local.fs = fs;
    }
    if gs != local.gs {
        // SEGURIDAD: igual que FS; en el núcleo KERNEL_GS_BASE es el GS de usuario.
        unsafe { registros::escribir_msr(msr::KERNEL_GS_BASE, gs) };
        local.gs = gs;
    }
    let cpu = cc.indice as u32;
    if !(local.vectorial_de == siguiente && s.ultima_cpu_vectorial.load(Ordering::Acquire) == cpu) {
        // SEGURIDAD: el hilo no corre (o es el actual que entra); el área es suya.
        unsafe { s.area_vectorial().restaurar() };
        local.vectorial_de = siguiente;
        s.ultima_cpu_vectorial.store(cpu, Ordering::Release);
    }
    aplicar_puertos_y_ssbd(local, proceso);
    s.huesped().al_poner_en_cpu();
}

/// Carga el mapa de puertos y SSBD del proceso si cambiaron en esta CPU.
fn aplicar_puertos_y_ssbd(local: &mut cola::Local, proceso: &super::Proceso) {
    let generacion = proceso.generacion_puertos();
    if local.puertos_de != proceso.id() || local.puertos_generacion != generacion {
        match proceso.mapa_puertos().lock().as_deref() {
            Some(mapa) => gdt::fijar_mapa_puertos(mapa),
            None => gdt::puertos_cerrados(),
        }
        local.puertos_de = proceso.id();
        local.puertos_generacion = generacion;
    }
    if caracteristicas::ssbd_disponible() {
        let quiere = proceso.quiere_ssbd();
        if quiere != local.ssbd {
            // `fijar_ssbd` solo falla sin SSBD, que se comprobó arriba.
            let _ = caracteristicas::fijar_ssbd(quiere);
            local.ssbd = quiere;
        }
    }
}

/// Lo primero que hace un hilo al volver a correr (o al empezar): termina
/// el cambio del hilo anterior.
pub(super) fn finalizar_cambio() {
    let cc = cola_actual();
    let anterior = {
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cc.local() };
        core::mem::replace(&mut local.anterior, ptr::null())
    };
    if anterior.is_null() {
        return;
    }
    // SEGURIDAD: el anterior vive por su referencia de planificación.
    let a = unsafe { &*anterior };
    let muerto = a.estado_interno() == hilo::estado::MUERTO;
    a.en_cpu.store(false, Ordering::Release);
    if muerto {
        let mut cabeza = MUERTOS.load(Ordering::Acquire);
        loop {
            a.siguiente_muerto.store(cabeza, Ordering::Relaxed);
            match MUERTOS.compare_exchange(cabeza, anterior.cast_mut(), Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(otra) => cabeza = otra,
            }
        }
        RECOLECCION.despertar_todos();
    } else if a.migrar.swap(false, Ordering::AcqRel) {
        let _p = a.planif.lock();
        if a.estado_interno() == hilo::estado::LISTO && !a.en_cola.load(Ordering::Acquire) {
            encolar_en_otra(a, registros::leer_tsc());
        }
    }
}

/// Suelta, con interrupciones habilitadas un momento, el espacio que esta
/// CPU dejó de usar en el último cambio.
fn soltar_espacios_pendientes() {
    let pendiente = {
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cola_actual().local() };
        local.soltar.take()
    };
    if let Some(espacio) = pendiente {
        // SEGURIDAD: no hay candados tomados (se soltaron todos antes de
        // cambiar); el hilo puede correr un momento con interrupciones.
        unsafe { registros::habilitar_interrupciones() };
        drop(espacio);
        registros::deshabilitar_interrupciones();
    }
}

/// Inicio de un hilo nuevo: igual que el final de `planificar`.
pub(super) fn al_empezar_hilo() {
    finalizar_cambio();
    soltar_espacios_pendientes();
}

// --- Vuelta a usuario ------------------------------------------------------------------

/// Antes de volver a usuario (interrupciones apagadas): puertos y SSBD al
/// día, registros de depuración y contabilidad.
pub(super) fn antes_de_volver_a_usuario(h: &Hilo) {
    let cc = cola_actual();
    // SEGURIDAD: esta CPU, interrupciones apagadas.
    let local = unsafe { cc.local() };
    aplicar_puertos_y_ssbd(local, h.proceso());
    // En el huésped valen sus propios registros (los maneja `avisos::huesped`).
    if h.usa_depuracion.load(Ordering::Acquire) && !h.huesped().en_huesped() {
        if let Some(regs) = *h.depuracion().lock() {
            depuracion::cargar(&regs);
            local.depuracion_cargada = true;
        }
    }
    let modo = if h.huesped().en_huesped() { Modo::Huesped } else { Modo::Usuario };
    contabilidad::transicion(cc, local, Some(h), modo, registros::leer_tsc());
}

/// Al entrar al núcleo desde usuario: contabilidad y registros de
/// depuración apagados (el núcleo nunca corre con los del programa).
pub(super) fn al_entrar_desde_usuario() {
    registros::sin_interrupciones(|| {
        let h = actual_crudo();
        let Some(cc) = cola_de(percpu::indice()) else {
            return;
        };
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cc.local() };
        if local.depuracion_cargada {
            depuracion::apagar();
            local.depuracion_cargada = false;
        }
        // SEGURIDAD: hilo actual, vivo.
        let hilo = (!h.is_null()).then(|| unsafe { &*h });
        contabilidad::transicion(cc, local, hilo, Modo::Nucleo, registros::leer_tsc());
    });
}

/// `entrar_usuario` va a cargar FS y GS de `registros`: la caché los anota.
pub(super) fn antes_de_entrar_usuario(registros_usuario: &RegistrosGenerales) {
    // SEGURIDAD: esta CPU, interrupciones apagadas.
    let local = unsafe { cola_actual().local() };
    local.fs = registros_usuario.fs_base;
    local.gs = registros_usuario.gs_base;
}

/// Vuelve a cargar en la CPU el estado guardado del hilo actual (lo cambió
/// un depurador mientras estaba detenido).
pub(super) fn recargar_estado_usuario(h: &Hilo) {
    registros::sin_interrupciones(|| {
        let cc = cola_actual();
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cc.local() };
        // SEGURIDAD: hilo actual con interrupciones apagadas.
        unsafe { h.area_vectorial().restaurar() };
        local.vectorial_de = ptr::from_ref(h);
        h.ultima_cpu_vectorial.store(cc.indice as u32, Ordering::Release);
        let fs = h.fs_base().load(Ordering::Acquire);
        let gs = h.gs_base().load(Ordering::Acquire);
        // SEGURIDAD: valores validados como canónicos al escribirlos.
        unsafe {
            registros::escribir_msr(msr::FS_BASE, fs);
            registros::escribir_msr(msr::KERNEL_GS_BASE, gs);
        }
        local.fs = fs;
        local.gs = gs;
    });
}

/// Corre `f` con el área vectorial del hilo actual al día y vuelve a cargar
/// lo que `f` deje en ella.
pub(super) fn con_area_vectorial<R>(h: &Hilo, f: impl FnOnce(&mut crate::cpu::fpu::AreaVectorial) -> R) -> R {
    registros::sin_interrupciones(|| {
        let cc = cola_actual();
        // SEGURIDAD: hilo actual de usuario, interrupciones apagadas: su
        // estado vivo está en los registros y nadie más toca el área.
        let area = unsafe { h.area_vectorial() };
        area.guardar();
        let resultado = f(area);
        area.restaurar();
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cc.local() };
        local.vectorial_de = ptr::from_ref(h);
        h.ultima_cpu_vectorial.store(cc.indice as u32, Ordering::Release);
        resultado
    })
}

// --- Inactivo y recolector ---------------------------------------------------------------

/// Bucle del hilo inactivo de cada CPU.
pub fn bucle_inactivo() -> ! {
    loop {
        registros::deshabilitar_interrupciones();
        crate::fallos::vigilante::latido();
        rcu::quieto();
        let cc = cola_actual();
        let ahora = registros::leer_tsc();
        if percpu::actual().reprogramar_pendiente().load(Ordering::Acquire) || cc.listos.load(Ordering::Acquire) > 0 {
            planificar(Salida::Volver);
            continue;
        }
        if equilibrio::robar(cc, ahora) {
            continue;
        }
        soltar_espacio_ocioso(cc);
        let espera = crate::reloj::temporizadores::proximo_limite().map_or(u64::MAX, |limite| {
            u64::try_from(limite.saturating_sub(crate::reloj::monotonico())).unwrap_or(0)
        });
        crate::energia::reposo(espera);
    }
}

/// Si al espacio que esta CPU tiene cargado ya solo lo sostienen las CPU que lo
/// tienen cargado, pasa a la tabla del núcleo y lo suelta (así un proceso muerto
/// no queda vivo por una CPU ociosa, ni por varias que se esperen entre sí).
/// Si alguna de las cuentas cambia mientras se miran, lo peor es soltar un
/// espacio vivo (se vuelve a cargar al entrar) o mirarlo otra vez al despertar.
fn soltar_espacio_ocioso(cc: &ColaCpu) {
    let viejo = {
        // SEGURIDAD: esta CPU, interrupciones apagadas.
        let local = unsafe { cc.local() };
        match local.espacio.as_ref() {
            Some(e) if solo_en_cpus(e) => {}
            _ => return,
        }
        crate::memoria::pcid::cargar_espacio(crate::memoria::paginas::raiz_nucleo(), crate::memoria::pcid::ID_NUCLEO);
        let viejo = local.espacio.take().expect("tareas: el espacio cargado desapareció");
        viejo.desactivar_en_esta_cpu();
        local.vectorial_de = ptr::null();
        // Antes de soltarlo: después esta CPU puede cargar otro.
        ESPACIOS[cc.indice].store(ptr::null_mut(), Ordering::Release);
        viejo
    };
    // SEGURIDAD: hilo inactivo sin candados tomados.
    unsafe { registros::habilitar_interrupciones() };
    drop(viejo);
    registros::deshabilitar_interrupciones();
}

/// Todas las referencias a `e` son de CPU que lo tienen cargado.
fn solo_en_cpus(e: &Arc<Espacio>) -> bool {
    let referencias = Arc::strong_count(e);
    let cpus = percpu::cantidad();
    if referencias == 1 || referencias > cpus {
        return referencias == 1;
    }
    let cargado = |p: &&AtomicPtr<Espacio>| ptr::eq(p.load(Ordering::Acquire), Arc::as_ptr(e));
    ESPACIOS[..cpus].iter().filter(cargado).count() >= referencias
}

/// Hilo recolector: suelta la referencia de planificación de los hilos
/// muertos (con la última se liberan su pila y su área).
pub(super) fn recolector(_: usize) {
    loop {
        let lista = MUERTOS.swap(ptr::null_mut(), Ordering::AcqRel);
        let mut actual = lista;
        while !actual.is_null() {
            // SEGURIDAD: hilo muerto entregado por `finalizar_cambio`, ya
            // fuera de toda CPU; su referencia de planificación es nuestra.
            let siguiente = unsafe { (*actual).siguiente_muerto.load(Ordering::Acquire) };
            // SEGURIDAD: la referencia salió de `Arc::into_raw` en
            // `poner_en_marcha` (o en `iniciar_cpu`) y se suelta una sola vez.
            drop(unsafe { Arc::from_raw(actual.cast_const()) });
            actual = siguiente;
            punto_de_preferencia();
        }
        let _ = RECOLECCION.esperar_mientras(
            || MUERTOS.load(Ordering::Acquire).is_null(),
            PLAZO_INFINITO,
            super::espera::Interrumpible::No,
        );
    }
}

/// Indica si la CPU `cpu` corre algo con prioridad menor que `p`.
pub(super) fn corre_menor_que(cpu: usize, p: Prioridad) -> bool {
    cola_de(cpu).is_some_and(|cc| {
        let actual = Prioridad::decodificar(cc.prioridad_actual.load(Ordering::Relaxed));
        INACTIVAS.contiene(cpu) || actual < p
    })
}

/// Indica si `p` es de tiempo real.
pub(super) fn es_tiempo_real(p: Prioridad) -> bool {
    p.banda == Banda::TiempoReal
}

/// Umbral de caché caliente en ciclos del TSC.
pub(super) fn frio_tsc() -> u64 {
    crate::reloj::ns_a_tsc(CACHE_CALIENTE_NS)
}

/// Mueve `h` (encolado en `origen`, con ambas colas tomadas) a `destino`.
pub(super) fn mover_encolado(
    origen: &ColaCpu,
    co: &mut cola::Cola,
    destino: &ColaCpu,
    cd: &mut cola::Cola,
    h: *const Hilo,
    ahora: u64,
) {
    co.actualizar(origen, ahora);
    cd.actualizar(destino, ahora);
    co.desencolar(h);
    // SEGURIDAD: hilo vivo encolado.
    let hilo = unsafe { &*h };
    hilo.fijar_cpu(destino.indice);
    cd.encolar(h, ahora, false);
    origen.publicar(co);
    destino.publicar(cd);
    revisar_expropiacion(destino, cd, h);
}
