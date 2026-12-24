//! RCU: lectura sin candados de datos que se reemplazan enteros.
//!
//! Los lectores (`leer`) no toman nada: solo anotan en su CPU que están
//! leyendo, y no pueden dormir ni ceder mientras leen. Quien reemplaza un
//! dato publica el nuevo (con un puntero atómico, por ejemplo) y, antes de
//! liberar el viejo, espera un periodo de gracia (`sincronizar`) o lo deja
//! para después (`diferir`).
//!
//! Un periodo de gracia termina cuando cada CPU que estaba en línea al
//! empezar pasó por un estado quieto: un cambio de hilo, una vuelta a
//! usuario o una vuelta del bucle inactivo, sin lectores abiertos. Como el
//! núcleo no se expropia a sí mismo, eso garantiza que ningún lector de
//! antes del periodo sigue leyendo. `sincronizar` manda la IPI de revisión a
//! las CPU que faltan para que no tarden (las inactivas despiertan y las que
//! corren código de usuario pasan por la vuelta).
//!
//! Lo diferido lo corre el hilo del núcleo "rcu", en tandas: un solo periodo
//! de gracia por tanda.

use alloc::boxed::Box;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::PLAZO_INFINITO;

use crate::cpu::interrupciones::VECTOR_REVISAR;
use crate::cpu::{LineaPropia, MAX_CPUS, MascaraCpus, PorCpu, percpu, registros};
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Lectores abiertos en cada CPU.
static LECTORES: PorCpu<LineaPropia<AtomicU32>> = PorCpu([const { LineaPropia(AtomicU32::new(0)) }; MAX_CPUS]);
/// Número del último periodo empezado y del último terminado.
static EMPEZADO: AtomicU64 = AtomicU64::new(0);
static TERMINADO: AtomicU64 = AtomicU64::new(0);
/// Hay un periodo en curso.
static EN_CURSO: AtomicBool = AtomicBool::new(false);
/// CPU que todavía deben pasar por un estado quieto, y cuántas son.
static FALTAN: MascaraCpus = MascaraCpus::vacia();
static CUENTA: AtomicU32 = AtomicU32::new(0);
/// Donde esperan los que sincronizan.
static ESPERA: ColaEspera = ColaEspera::nueva();

/// Trabajo diferido (lista enlazada que se arma sin candado).
struct Diferido {
    trabajo: Box<dyn FnOnce() + Send>,
    siguiente: *mut Diferido,
}

static DIFERIDOS: AtomicPtr<Diferido> = AtomicPtr::new(ptr::null_mut());
static ESPERA_HILO: ColaEspera = ColaEspera::nueva();

/// Guarda de una lectura RCU; al soltarla, la lectura termina.
pub struct GuardaRcu {
    cpu: usize,
    /// No se puede mandar a otra CPU (la cuenta es de esta).
    _no_send: core::marker::PhantomData<*const ()>,
}

impl Drop for GuardaRcu {
    fn drop(&mut self) {
        let anterior = LECTORES.0[self.cpu].fetch_sub(1, Ordering::Release);
        assert!(anterior > 0, "rcu: se cerró una lectura que no estaba abierta");
    }
}

/// Abre una lectura RCU. Mientras dure la guarda no se puede dormir ni ceder
/// la CPU (el hilo no cambia de CPU porque el núcleo no se expropia).
pub fn abrir_lectura() -> GuardaRcu {
    let cpu = if percpu::id_para_candado() == u32::MAX { 0 } else { percpu::indice() };
    LECTORES.0[cpu].fetch_add(1, Ordering::Acquire);
    GuardaRcu { cpu, _no_send: core::marker::PhantomData }
}

/// Corre `f` como lectura RCU.
pub fn leer<R>(f: impl FnOnce() -> R) -> R {
    let _guarda = abrir_lectura();
    f()
}

/// Lectores abiertos en esta CPU.
pub fn lectores_en_esta_cpu() -> u32 {
    if percpu::id_para_candado() == u32::MAX {
        return LECTORES.0[0].load(Ordering::Relaxed);
    }
    LECTORES.actual().load(Ordering::Relaxed)
}

/// Esta CPU pasó por un estado quieto (lo llama `tareas` al cambiar de
/// hilo, al volver a usuario y en el bucle inactivo).
pub(crate) fn quieto() {
    if percpu::id_para_candado() == u32::MAX {
        return;
    }
    let cpu = percpu::indice();
    if !FALTAN.contiene(cpu) || LECTORES.0[cpu].load(Ordering::Relaxed) != 0 {
        return;
    }
    if FALTAN.quitar_si_estaba(cpu) && CUENTA.fetch_sub(1, Ordering::AcqRel) == 1 {
        terminar_periodo();
    }
}

fn terminar_periodo() {
    TERMINADO.fetch_max(EMPEZADO.load(Ordering::Acquire), Ordering::AcqRel);
    EN_CURSO.store(false, Ordering::Release);
    ESPERA.despertar_todos();
}

/// Intenta empezar un periodo. Devuelve su número, o `None` si ya hay uno
/// en curso.
fn empezar_periodo() -> Option<u64> {
    if EN_CURSO.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return None;
    }
    let numero = EMPEZADO.fetch_add(1, Ordering::AcqRel) + 1;
    // Solo cuentan las CPU en línea (la que llama lo está).
    let en_linea = |cpu: usize| percpu::de(cpu).is_some_and(|d| d.en_linea()) || cpu == percpu::indice();
    let total = (0..percpu::cantidad()).filter(|&c| en_linea(c)).count();
    // La cuenta va primero: así una CPU que pasa por `quieto` mientras se
    // arma la máscara descuenta sobre el total correcto.
    CUENTA.store(total as u32, Ordering::Release);
    for cpu in (0..percpu::cantidad()).filter(|&c| en_linea(c)) {
        FALTAN.poner(cpu);
    }
    Some(numero)
}

/// Espera un periodo de gracia completo: cuando vuelve, ninguna lectura que
/// estuviera abierta al llamarla sigue abierta. Duerme; no se llama con
/// candados tomados ni dentro de una lectura.
pub fn sincronizar() {
    assert!(lectores_en_esta_cpu() == 0, "rcu: sincronizar dentro de una lectura");
    if percpu::id_para_candado() == u32::MAX {
        // Antes de que GS esté listo solo corre la CPU de arranque, sin
        // hilos: la única lectura posible sería la de quien llama.
        return;
    }
    // Hace falta un periodo que empiece después de esta llamada.
    let objetivo = loop {
        if let Some(numero) = empezar_periodo() {
            break numero;
        }
        let en_curso = EMPEZADO.load(Ordering::Acquire);
        esperar_hasta(en_curso);
    };
    registros::sin_interrupciones(quieto);
    for cpu in FALTAN.iterar() {
        if cpu != percpu::indice()
            && let Some(datos) = percpu::de(cpu)
            && datos.en_linea()
        {
            crate::cpu::apic::enviar_ipi(datos.id_apic(), VECTOR_REVISAR);
        }
    }
    esperar_hasta(objetivo);
}

fn esperar_hasta(numero: u64) {
    if crate::tareas::hilo_actual_crudo().is_null() {
        // Sin planificador en esta CPU (arranque): se gira pasando por el
        // estado quieto propio; las demás CPU lo hacen en su bucle.
        while TERMINADO.load(Ordering::Acquire) < numero {
            registros::sin_interrupciones(quieto);
            registros::pausa();
        }
        return;
    }
    // La espera no se interrumpe: solo vuelve cuando el periodo termina.
    let _ = ESPERA.esperar_mientras(|| TERMINADO.load(Ordering::Acquire) < numero, PLAZO_INFINITO, Interrumpible::No);
}

/// Corre `trabajo` después de un periodo de gracia (en el hilo "rcu"). Se
/// puede llamar con interrupciones apagadas y con candados tomados, salvo
/// los del planificador (despierta al hilo "rcu").
pub fn diferir(trabajo: Box<dyn FnOnce() + Send>) {
    let nodo = Box::into_raw(Box::new(Diferido { trabajo, siguiente: ptr::null_mut() }));
    let mut cabeza = DIFERIDOS.load(Ordering::Acquire);
    loop {
        // SEGURIDAD: nodo propio recién creado, todavía no publicado.
        unsafe { (*nodo).siguiente = cabeza };
        match DIFERIDOS.compare_exchange(cabeza, nodo, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(otra) => cabeza = otra,
        }
    }
    ESPERA_HILO.despertar_todos();
}

/// Hilo "rcu": toma lo diferido, espera un periodo y lo corre.
pub(crate) fn hilo_rcu(_: usize) {
    loop {
        let _ = ESPERA_HILO.esperar_mientras(
            || DIFERIDOS.load(Ordering::Acquire).is_null(),
            PLAZO_INFINITO,
            Interrumpible::No,
        );
        let mut lista = DIFERIDOS.swap(ptr::null_mut(), Ordering::AcqRel);
        if lista.is_null() {
            continue;
        }
        sincronizar();
        while !lista.is_null() {
            // SEGURIDAD: nodos creados con `Box::into_raw` en `diferir` y
            // sacados de la lista de una vez; cada uno se toma una sola vez.
            let Diferido { trabajo, siguiente } = *unsafe { Box::from_raw(lista) };
            lista = siguiente;
            trabajo();
            crate::tareas::planificador::punto_de_preferencia();
        }
    }
}
