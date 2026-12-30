//! Mediciones del núcleo: tiempos y cuentas por CPU, contadores de rendimiento
//! (PMU), trazas y la barra de arriba de la pantalla.
//!
//! - `tiempos`: acumuladores por CPU y muestreador de un segundo que publica
//!   ocupación, frecuencia y tasas.
//! - `pmu`: contadores de rendimiento de Zen como objeto del núcleo.
//! - `traza`: anillo de eventos por CPU con categorías que se encienden aparte.
//! - `barra`: las dos filas de la pantalla.
//! - `muestreo`: con la opción `medir`, qué corre y dónde se espera.
//!
//! Los datos los entregan las demás piezas con llamadas baratas y sin
//! candados (`contabilizar`, `contar`, `traza::registrar`,
//! `al_cambiar_hilo`); esta pieza no toca el planificador ni la memoria, solo
//! lee lo que ellos publican.
//!
//! Orden de arranque: `iniciar(info)` después de `opciones::iniciar` y del
//! reloj; `iniciar_cpu()` en cada CPU después de `reloj::iniciar_cpu()`;
//! `marcar_nucleo_listo()` cuando el núcleo termina de arrancar.

pub mod barra;
pub mod muestreo;
pub mod pmu;
pub mod tiempos;
pub mod traza;

use core::sync::atomic::{AtomicU64, Ordering};

use comun::arranque::InfoArranque;
use comun::llamadas::{MedicionesCpu, MedicionesSistema};

pub use pmu::{Contadores, al_cambiar_hilo};
pub use tiempos::{contabilizar, contar, contar_n};

use crate::cpu::percpu;
use crate::cpu::registros;
use crate::reloj;

/// En qué estuvo una CPU durante un intervalo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    /// Ejecutando código de un programa.
    Usuario,
    /// Ejecutando código del núcleo para un hilo.
    Nucleo,
    /// Atendiendo una interrupción.
    Interrupcion,
    /// Sin nada que ejecutar.
    Inactivo,
    /// Ejecutando código de un invitado de máquina virtual (se cuenta como usuario).
    Huesped,
}

/// Eventos que se cuentan por CPU con `contar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contador {
    CambiosContexto,
    FallosPagina,
    Ipis,
    VaciadosTlb,
}

static TSC_INICIO_CARGADOR: AtomicU64 = AtomicU64::new(0);
static TSC_SALTO_NUCLEO: AtomicU64 = AtomicU64::new(0);
static TSC_NUCLEO_LISTO: AtomicU64 = AtomicU64::new(0);

/// Prepara las mediciones: lee las opciones `barra` y `traza`, comprueba la
/// PMU y guarda los instantes de arranque que dio el cargador.
pub fn iniciar(info: &InfoArranque) {
    TSC_INICIO_CARGADOR.store(info.tsc_inicio_cargador, Ordering::Relaxed);
    TSC_SALTO_NUCLEO.store(info.tsc_salto_nucleo, Ordering::Relaxed);
    barra::iniciar();
    traza::iniciar(info);
    tiempos::iniciar();
    pmu::iniciar();
    muestreo::iniciar(info);
    crate::info!(
        "medicion: barra {}, trazas {:#x}, PMU {}",
        if barra::activa() { "encendida" } else { "apagada" },
        traza::activas(),
        match pmu::cantidades() {
            Some((generales, 0, _)) => alloc::format!("{generales} contadores"),
            Some((generales, fijos, _)) => alloc::format!("{generales} contadores y {fijos} fijos"),
            None => alloc::string::String::from("no disponible"),
        }
    );
}

/// Prepara la CPU que ejecuta: anillo de trazas, PMU detenida y muestreador.
pub fn iniciar_cpu() {
    traza::iniciar_cpu();
    pmu::reiniciar_cpu();
    tiempos::iniciar_cpu();
    muestreo::iniciar_cpu();
}

/// El núcleo terminó de arrancar: fija el instante que usa la barra.
pub fn marcar_nucleo_listo() {
    TSC_NUCLEO_LISTO.store(registros::leer_tsc(), Ordering::Release);
}

/// Lo que tardó el cargador en entregar el control al núcleo, en ns (0 si no se sabe).
pub fn arranque_cargador_ns() -> u64 {
    let inicio = TSC_INICIO_CARGADOR.load(Ordering::Relaxed);
    let salto = TSC_SALTO_NUCLEO.load(Ordering::Relaxed);
    if inicio == 0 || salto <= inicio {
        return 0;
    }
    reloj::tsc_a_ns(salto - inicio)
}

/// Lo que tardó el núcleo en arrancar, en ns (0 mientras no termine).
pub fn arranque_nucleo_ns() -> u64 {
    let salto = TSC_SALTO_NUCLEO.load(Ordering::Relaxed);
    let listo = TSC_NUCLEO_LISTO.load(Ordering::Acquire);
    if salto == 0 || listo <= salto {
        return 0;
    }
    reloj::tsc_a_ns(listo - salto)
}

/// Mediciones de la CPU `cpu`, o `None` si no existe.
pub fn mediciones_cpu(cpu: usize) -> Option<MedicionesCpu> {
    tiempos::mediciones_cpu(cpu)
}

/// Mediciones de todo el sistema.
pub fn mediciones_sistema() -> MedicionesSistema {
    let memoria = crate::memoria::estadisticas();
    MedicionesSistema {
        tiempo_encendido_ns: reloj::monotonico().max(0) as u64,
        cpus: percpu::cantidad() as u32,
        procesos: crate::tareas::cantidad_procesos(),
        hilos: crate::tareas::cantidad_hilos(),
        _relleno: 0,
        memoria_total: memoria.total,
        memoria_libre: memoria.libre,
        memoria_nucleo: memoria.nucleo,
        memoria_paginas_tablas: memoria.tablas_paginas,
        memoria_recuperable: memoria.recuperable,
        arranque_cargador_ns: arranque_cargador_ns(),
        arranque_nucleo_ns: arranque_nucleo_ns(),
    }
}
