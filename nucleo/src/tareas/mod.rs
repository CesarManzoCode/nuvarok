//! Tareas: procesos, hilos, grupos, planificador, esperas y futex.
//!
//! Piezas:
//! - `proceso`, `hilo`, `grupo`: los objetos y su vida.
//! - `prioridad`: clases, pesos y prioridades comparables.
//! - `cola`, `arbol`, `estadistica`: la cola de listos de cada CPU (tiempo
//!   real con 64 niveles, EEVDF para Normal y Lotes, Inactivo), su árbol
//!   aumentado y sus promedios e histogramas.
//! - `planificador`, `equilibrio`, `contabilidad`: elegir, cambiar de hilo,
//!   repartir entre CPU y contar el tiempo con el TSC.
//! - `topologia`: qué CPU comparten núcleo, caché, paquete y nodo, y cuánto
//!   rinde cada una.
//! - `espera`, `herencia`, `futex`: dormir y despertar, herencia de
//!   prioridad y esperas sobre palabras de usuario.
//! - `depuracion`: registros de depuración de los hilos.
//!
//! Orden de arranque: `iniciar()` una vez en la CPU de arranque (con la
//! memoria, los objetos y el reloj listos); `iniciar_cpu()` en cada CPU
//! (también en la de arranque, después de `iniciar`) con su APIC y sus
//! temporizadores listos; por último `comenzar()` en cada CPU, que no vuelve.
//!
//! El integrador llama a `entrada_desde_usuario()` al principio de cada
//! entrada al núcleo desde modo usuario (llamada al sistema, interrupción o
//! excepción con marco de usuario), antes de habilitar interrupciones.

mod arbol;
mod cola;
mod contabilidad;
mod depuracion;
mod equilibrio;
pub mod espera;
mod estadistica;
pub mod futex;
mod grupo;
pub(crate) mod herencia;
mod hilo;
pub mod pila_sombra;
pub mod planificador;
pub mod prioridad;
mod proceso;
pub mod topologia;

pub use depuracion::{leer_dr6, validar as validar_depuracion};
pub use grupo::{Grupo, PERIODO_CUOTA_NS, PROFUNDIDAD_MAXIMA};
pub use hilo::{Afinidad, EstadoDetenido, Hilo, PAGINAS_PILA, PAGINAS_PILA_INICIO, Suspension, para_cada_hilo_en_fallo};
pub use prioridad::{Clase, Parametros, Prioridad};
pub use proceso::{MAX_NOMBRE, MapaPuertos, Proceso, SimbolosPrograma};

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::Error;

use crate::cpu::fpu::AreaVectorial;
use crate::cpu::{MarcoInterrupcion, percpu, registros};
use crate::sinc::{Candado, Una};

static GRUPO_RAIZ: Una<Arc<Grupo>> = Una::new();
static PROCESO_NUCLEO: Una<Arc<Proceso>> = Una::new();
static HILOS_DEL_SISTEMA: AtomicBool = AtomicBool::new(false);

/// Prepara las tareas en la CPU de arranque: grupo raíz y proceso del núcleo.
pub fn iniciar() -> Result<(), Error> {
    let raiz = Grupo::raiz();
    let espacio = crate::memoria::Espacio::nuevo(None)?;
    let nucleo = Proceso::construir(&raiz, "nucleo", espacio, None, true)?;
    GRUPO_RAIZ.iniciar(raiz).map_err(|_| Error::EstadoIncorrecto)?;
    PROCESO_NUCLEO.iniciar(nucleo).map_err(|_| Error::EstadoIncorrecto)?;
    Ok(())
}

/// Prepara la cola y el hilo inactivo de esta CPU. La primera vez crea
/// además los hilos del sistema (recolector y RCU).
pub fn iniciar_cpu() -> Result<(), Error> {
    planificador::iniciar_cpu()?;
    if !HILOS_DEL_SISTEMA.swap(true, Ordering::AcqRel) {
        hilo_del_nucleo("recolector", planificador::recolector, 0)?;
        hilo_del_nucleo("rcu", crate::sinc::rcu::hilo_rcu, 0)?;
    }
    Ok(())
}

/// Empieza a planificar en esta CPU. No vuelve.
pub fn comenzar() -> ! {
    planificador::comenzar()
}

/// Grupo raíz.
pub fn grupo_raiz() -> Arc<Grupo> {
    GRUPO_RAIZ.obtener().clone()
}

/// Proceso del núcleo (dueño de los hilos del núcleo).
pub fn proceso_nucleo() -> &'static Arc<Proceso> {
    PROCESO_NUCLEO.obtener()
}

/// Crea y arranca un hilo del núcleo que corre `funcion(dato)`; al volver
/// de `funcion`, el hilo muere.
pub fn hilo_del_nucleo(nombre: &'static str, funcion: fn(usize), dato: usize) -> Result<Arc<Hilo>, Error> {
    hilo_del_nucleo_con_pila(nombre, funcion, dato, PAGINAS_PILA)
}

/// Como `hilo_del_nucleo`, con una pila de `paginas_pila` páginas.
pub fn hilo_del_nucleo_con_pila(
    nombre: &'static str,
    funcion: fn(usize),
    dato: usize,
    paginas_pila: usize,
) -> Result<Arc<Hilo>, Error> {
    let hilo = Hilo::construir(proceso_nucleo(), nombre, true, paginas_pila)?;
    hilo.iniciar_nucleo(funcion, dato)?;
    Ok(hilo)
}

/// Procesos que no terminaron.
pub fn cantidad_procesos() -> u32 {
    proceso::PROCESOS_VIVOS.load(Ordering::Relaxed)
}

/// Hilos que existen y no murieron (incluidos los del núcleo).
pub fn cantidad_hilos() -> u32 {
    hilo::HILOS_VIVOS.load(Ordering::Relaxed)
}

// --- Recorridos sin esperar ---------------------------------------------------------
//
// Lo que sigue lo usan las estadísticas del núcleo, que se leen desde modo
// usuario y no pueden trabar a nadie: ninguno hace `lock()`; si el candado de
// una lista está tomado en este instante devuelven `DebeEsperar` y quien llama
// vuelve a pedirlo.

/// Veces que `copiar_sin_esperar` reintenta si la lista creció mientras se
/// reservaba el lugar para copiarla.
const INTENTOS_COPIA: usize = 4;

/// Copia el contenido de `candado` a un vector sin esperar el candado y sin
/// reservar memoria con él tomado: mide la lista (`largo`), reserva afuera, y
/// toma el candado otra vez solo para copiar (`copiar`, que no puede pedir más
/// lugar que `largo` elementos). Si la lista creció mientras tanto reintenta;
/// si el candado está tomado, `DebeEsperar`.
fn copiar_sin_esperar<T, R>(
    candado: &Candado<T>,
    largo: impl Fn(&T) -> usize,
    copiar: impl Fn(&T, &mut Vec<R>),
) -> Result<Vec<R>, Error> {
    let mut copia: Vec<R> = Vec::new();
    for _ in 0..INTENTOS_COPIA {
        let necesario = {
            let guarda = candado.try_lock().ok_or(Error::DebeEsperar)?;
            largo(&guarda)
        };
        // Lo que quedó de un intento anterior se suelta con el candado libre.
        copia.clear();
        copia.try_reserve(necesario.saturating_add(4)).map_err(|_| Error::SinMemoria)?;
        let guarda = candado.try_lock().ok_or(Error::DebeEsperar)?;
        if largo(&guarda) > copia.capacity() {
            continue;
        }
        copiar(&guarda, &mut copia);
        drop(guarda);
        return Ok(copia);
    }
    Err(Error::DebeEsperar)
}

/// Todos los grupos vivos (el raíz primero, después los de cada nivel), sin
/// esperar ningún candado.
pub fn grupos_sin_esperar() -> Result<Vec<Arc<Grupo>>, Error> {
    let mut todos: Vec<Arc<Grupo>> = Vec::new();
    todos.try_reserve(8).map_err(|_| Error::SinMemoria)?;
    todos.push(grupo_raiz());
    let mut siguiente = 0;
    while siguiente < todos.len() {
        let hijos = todos[siguiente].hijos_sin_esperar()?;
        todos.try_reserve(hijos.len()).map_err(|_| Error::SinMemoria)?;
        todos.extend(hijos);
        siguiente += 1;
    }
    Ok(todos)
}

/// Todos los procesos vivos de todos los grupos, sin esperar ningún candado.
pub fn procesos_sin_esperar() -> Result<Vec<Arc<Proceso>>, Error> {
    let grupos = grupos_sin_esperar()?;
    let mut todos: Vec<Arc<Proceso>> = Vec::new();
    for grupo in &grupos {
        let procesos = grupo.procesos_sin_esperar()?;
        todos.try_reserve(procesos.len()).map_err(|_| Error::SinMemoria)?;
        todos.extend(procesos);
    }
    Ok(todos)
}

// --- Hilo actual -------------------------------------------------------------------

pub(crate) fn hilo_actual_crudo() -> *const Hilo {
    planificador::actual_crudo()
}

/// Política de memoria del hilo que corre (`Cercana` si no hay).
pub(crate) fn politica_de_memoria() -> crate::memoria::nodos::Politica {
    let crudo = hilo_actual_crudo();
    if crudo.is_null() {
        return crate::memoria::nodos::Politica::Cercana;
    }
    // SEGURIDAD: el hilo actual vive por su referencia de planificación
    // mientras corre.
    unsafe { &*crudo }.politica()
}

/// El hilo que corre. Pánico si no hay (antes de `comenzar`).
pub fn hilo_actual() -> Arc<Hilo> {
    hilo_actual_opcional().expect("tareas: no hay hilo actual (el planificador no comenzó en esta CPU)")
}

/// El hilo que corre, si hay.
pub fn hilo_actual_opcional() -> Option<Arc<Hilo>> {
    let crudo = hilo_actual_crudo();
    // SEGURIDAD: el hilo actual vive por su referencia de planificación
    // mientras corre.
    (!crudo.is_null()).then(|| unsafe { &*crudo }.como_arc())
}

/// Proceso del hilo que corre, si hay.
pub fn proceso_actual() -> Option<Arc<Proceso>> {
    let crudo = hilo_actual_crudo();
    // SEGURIDAD: como en `hilo_actual_opcional`.
    (!crudo.is_null()).then(|| unsafe { &*crudo }.proceso().clone())
}

// --- Entradas y salidas de usuario ---------------------------------------------------

/// Al entrar al núcleo desde usuario (lo llama el integrador en cada entrada
/// con marco de usuario, antes de habilitar interrupciones).
pub fn entrada_desde_usuario() {
    planificador::al_entrar_desde_usuario();
}

/// Última revisión antes de volver a usuario, con interrupciones apagadas:
/// reprogramación pendiente, terminación, suspensión, cuota del grupo,
/// puertos y avisos. Vuelve con interrupciones apagadas.
pub fn al_volver_a_usuario(marco: &mut MarcoInterrupcion) {
    loop {
        registros::deshabilitar_interrupciones();
        let crudo = hilo_actual_crudo();
        if crudo.is_null() {
            return;
        }
        // SEGURIDAD: hilo actual.
        let h = unsafe { &*crudo };
        crate::sinc::rcu::quieto();
        if percpu::actual().reprogramar_pendiente().load(Ordering::Acquire) {
            planificador::reprogramar_ahora();
            continue;
        }
        if h.terminacion_pedida() {
            // SEGURIDAD: sin candados; morir duerme y cambia de hilo.
            unsafe { registros::habilitar_interrupciones() };
            salir();
        }
        if h.suspendido() {
            h.detener_suspendido(marco);
            continue;
        }
        if h.proceso().grupo().limitado_ahora() {
            // SEGURIDAD: sin candados; la espera duerme.
            unsafe { registros::habilitar_interrupciones() };
            h.proceso().grupo().esperar_cuota();
            continue;
        }
        crate::avisos::al_volver_a_usuario(marco);
        registros::deshabilitar_interrupciones();
        // `avisos` pudo habilitar interrupciones y dormir: si algo quedó
        // pendiente, otra vuelta.
        // SEGURIDAD: hilo actual (pudo cambiar de CPU, no de hilo).
        let h = unsafe { &*hilo_actual_crudo() };
        let pendiente = percpu::actual().reprogramar_pendiente().load(Ordering::Acquire)
            || h.terminacion_pedida()
            || h.suspendido();
        if pendiente {
            continue;
        }
        planificador::antes_de_volver_a_usuario(h);
        return;
    }
}

/// Termina el hilo actual. No vuelve. Si era el último hilo vivo de su
/// proceso, el proceso termina (con el código fijado por `terminar`, o 0).
pub fn salir() -> ! {
    let crudo = hilo_actual_crudo();
    assert!(!crudo.is_null(), "tareas: salir sin hilo actual");
    // SEGURIDAD: hilo actual.
    let h = unsafe { &*crudo };
    h.preparar_muerte();
    planificador::morir()
}

/// Termina el proceso actual con `codigo` y el hilo actual. No vuelve.
pub fn salir_del_proceso(codigo: i64) -> ! {
    if let Some(p) = proceso_actual() {
        p.terminar(codigo);
    }
    salir()
}

/// Corre `f` con el área vectorial del hilo actual (de usuario) al día; lo
/// que `f` deje en ella es el estado con que el hilo sigue.
pub fn con_area_vectorial<R>(f: impl FnOnce(&mut AreaVectorial) -> R) -> R {
    let crudo = hilo_actual_crudo();
    assert!(!crudo.is_null(), "tareas: con_area_vectorial sin hilo actual");
    // SEGURIDAD: hilo actual.
    let h = unsafe { &*crudo };
    assert!(!h.es_del_nucleo(), "tareas: un hilo del núcleo no tiene estado vectorial de usuario");
    planificador::con_area_vectorial(h, f)
}
