//! Detector de CPU trabadas (vigilante de bloqueos).
//!
//! Cada CPU lleva un contador de latidos (`LATIDOS`) que sube en dos
//! momentos: en cada cambio de hilo y en el hilo inactivo (`latido`, que llama
//! `tareas`) y en el temporizador propio de cada CPU (`iniciar_cpu`), que
//! dispara una vez por segundo. Ese mismo temporizador mira las demás CPU: si
//! el contador de alguna no se movió en `LIMITE_NS` (10 s), esa CPU está
//! atrapada con las interrupciones apagadas o en un bucle sin ceder, y ningún
//! temporizador suyo corre. El vigilante no depende de lo vigilado: le manda
//! una NMI, que entra aunque las interrupciones estén apagadas, y en el
//! manejador de esa NMI (`fallos::nmi`) la CPU trabada muestra la pantalla de
//! fallo con su propio estado: de ahí sale dónde está atascada. Si ni la NMI
//! responde en 1 s, la CPU que detectó el problema muestra el fallo con lo que
//! sabe.
//!
//! El mismo temporizador de 1 s informa por el registro las NMI sin causa
//! conocida y los machine checks recuperados, que los manejadores de esas
//! excepciones solo cuentan (no pueden tomar el candado del registro).
//!
//! El temporizador usa `holgura`, así que se junta con otros despertares y no
//! cuesta una interrupción más por CPU por segundo si ya había otra.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::{apic, registros};
use crate::reloj::{self, Temporizador};

/// Tiempo sin latidos tras el cual una CPU se considera trabada.
pub const LIMITE_NS: u64 = 10_000_000_000;
/// Periodo del temporizador de cada CPU.
const PERIODO_NS: i64 = 1_000_000_000;
/// Cuánto puede retrasarse el temporizador para juntarse con otros.
const HOLGURA_NS: u64 = 500_000_000;
/// Cuánto se espera a que la CPU trabada responda a la NMI.
const ESPERA_NMI_NS: u64 = 1_000_000_000;

static LATIDOS: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
/// Último valor de latidos que algún observador vio de cada CPU.
static VISTO: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
/// TSC en que se vio cambiar por última vez el contador de cada CPU (0 = sin ver).
static VISTO_TSC: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
/// Se le mandó la NMI del vigilante a esta CPU y todavía no la atendió.
static PIDE_ESTADO: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);
/// Ya se disparó la alarma de esta CPU (solo suena una vez).
static DETECTADA: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);
/// CPU que detectó el bloqueo y segundos sin latidos, para la pantalla de fallo.
static DETECTOR: AtomicUsize = AtomicUsize::new(0);
static SEGUNDOS: AtomicU64 = AtomicU64::new(0);

static TEMPORIZADORES: PorCpu<Temporizador> = PorCpu([const { Temporizador::new() }; MAX_CPUS]);

/// Un latido de esta CPU: el planificador lo llama en cada cambio de hilo y el
/// hilo inactivo cada vez que despierta. Barato: un incremento.
#[inline]
pub fn latido() {
    if percpu::id_para_candado() == u32::MAX {
        return;
    }
    LATIDOS.actual().fetch_add(1, Ordering::Relaxed);
}

/// Arma el temporizador de vigilancia de esta CPU. Se llama en cada CPU, con
/// su APIC local y su reloj ya iniciados (después de `reloj::iniciar_cpu`).
pub fn iniciar_cpu() {
    let yo = percpu::indice();
    LATIDOS.0[yo].fetch_add(1, Ordering::Relaxed);
    VISTO_TSC.0[yo].store(registros::leer_tsc().max(1), Ordering::Relaxed);
    DETECTADA.0[yo].store(false, Ordering::Relaxed);
    TEMPORIZADORES.0[yo].armar(reloj::monotonico().saturating_add(PERIODO_NS), HOLGURA_NS, tic, yo);
}

/// La máquina estuvo detenida por el depurador del núcleo: ninguna CPU tuvo
/// latidos mientras tanto. Se da a todas por vistas ahora, para que el
/// tiempo detenido no cuente como CPU trabada.
pub fn tras_parada() {
    let ahora = registros::leer_tsc().max(1);
    for cpu in 0..percpu::cantidad() {
        VISTO.0[cpu].store(LATIDOS.0[cpu].load(Ordering::Acquire), Ordering::Relaxed);
        VISTO_TSC.0[cpu].store(ahora, Ordering::Relaxed);
    }
}

/// Si el vigilante pidió el estado de esta CPU, lo consume y devuelve quién lo
/// detectó y cuántos segundos llevaba sin latidos. Lo llama `fallos::nmi`.
pub(super) fn tomar_pedido_nmi() -> Option<(usize, u64)> {
    if PIDE_ESTADO.actual().swap(false, Ordering::AcqRel) {
        Some((DETECTOR.load(Ordering::Relaxed), SEGUNDOS.load(Ordering::Relaxed)))
    } else {
        None
    }
}

/// Disparo del temporizador de la CPU `yo`.
fn tic(yo: usize) {
    LATIDOS.0[yo].fetch_add(1, Ordering::Relaxed);
    TEMPORIZADORES.0[yo].armar(reloj::monotonico().saturating_add(PERIODO_NS), HOLGURA_NS, tic, yo);
    if super::en_curso() || crate::depurador::en_parada() {
        // Con la máquina detenida por el depurador, una CPU sin latidos no
        // está trabada: está detenida a pedido.
        return;
    }
    super::informar_pendientes();
    crate::medicion::muestreo::revisar_latido();
    observar(yo);
}

/// Mira las demás CPU en línea y avisa de la que no avanza.
fn observar(yo: usize) {
    if reloj::frecuencia_tsc() == 0 {
        return;
    }
    let ahora = registros::leer_tsc();
    let limite = reloj::ns_a_tsc(LIMITE_NS);
    for cpu in 0..percpu::cantidad() {
        if cpu == yo {
            continue;
        }
        let Some(datos) = percpu::de(cpu) else {
            continue;
        };
        if !datos.en_linea() {
            continue;
        }
        let latido = LATIDOS.0[cpu].load(Ordering::Acquire);
        let visto_tsc = VISTO_TSC.0[cpu].load(Ordering::Relaxed);
        if visto_tsc == 0 || latido != VISTO.0[cpu].load(Ordering::Relaxed) {
            VISTO.0[cpu].store(latido, Ordering::Relaxed);
            VISTO_TSC.0[cpu].store(ahora.max(1), Ordering::Relaxed);
            continue;
        }
        // Saturar: el TSC de otra CPU puede estar unos ciclos adelantado.
        let sin_latidos = ahora.saturating_sub(visto_tsc);
        if sin_latidos > limite && !DETECTADA.0[cpu].swap(true, Ordering::AcqRel) {
            pedir_estado(cpu, yo, sin_latidos);
        }
    }
}

/// Manda la NMI del vigilante a `cpu` y espera a que muestre el fallo. No vuelve.
fn pedir_estado(cpu: usize, detector: usize, sin_latidos: u64) -> ! {
    let segundos = reloj::tsc_a_ns(sin_latidos) / 1_000_000_000;
    DETECTOR.store(detector, Ordering::Relaxed);
    SEGUNDOS.store(segundos, Ordering::Relaxed);
    PIDE_ESTADO.0[cpu].store(true, Ordering::Release);
    if let Some(datos) = percpu::de(cpu) {
        apic::enviar_nmi(datos.id_apic());
    }
    let inicio = registros::leer_tsc();
    let espera = reloj::ns_a_tsc(ESPERA_NMI_NS);
    while !super::en_curso() && registros::leer_tsc().saturating_sub(inicio) < espera {
        registros::pausa();
    }
    if super::en_curso() {
        // La CPU trabada ya muestra el fallo: esta espera a que la detenga.
        loop {
            registros::pausa();
        }
    }
    PIDE_ESTADO.0[cpu].store(false, Ordering::Release);
    super::bloqueo_sin_respuesta(cpu, segundos)
}
