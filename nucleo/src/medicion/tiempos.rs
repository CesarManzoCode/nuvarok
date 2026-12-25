//! Tiempos y cuentas por CPU, y el muestreador que saca los derivados.
//!
//! Cada CPU lleva sus acumuladores atómicos (nanosegundos por modo y cuentas de
//! eventos) y un temporizador propio de un segundo (`PERIODO_NS`, con holgura
//! para agruparse con otros despertares). En cada disparo el muestreador de esa
//! CPU compara los acumuladores con los de la vez anterior y publica, también en
//! atómicos, lo que usan la barra y las llamadas: ocupación y reparto en
//! milésimas, frecuencia efectiva y tasas por segundo. Medir con el temporizador
//! de cada CPU (y no desde el exterior) evita el problema del segmento en curso:
//! cada CPU solo compara cosas que ya cerró.
//!
//! La CPU 0, al terminar su muestreo, dibuja la barra.
//!
//! # Frecuencia efectiva
//! `APERF` cuenta a la frecuencia real mientras la CPU ejecuta y `MPERF` a la
//! frecuencia del TSC; el cociente de sus variaciones por la frecuencia del TSC
//! es la frecuencia media del último segundo (CPUID 6, ECX bit 0).

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::MedicionesCpu;

use super::{Contador, Modo, barra, pmu};
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::{self, cpuid, msr};
use crate::reloj::{self, Temporizador};

/// Cada cuánto muestrea cada CPU.
pub const PERIODO_NS: i64 = 1_000_000_000;
/// Cuánto puede retrasarse el disparo para juntarse con otros.
const HOLGURA_NS: u64 = 500_000_000;

/// Acumuladores de tiempo de una CPU, en ns. En líneas propias, como `Cuentas`:
/// las escribe su CPU en cada transición.
#[repr(align(64))]
struct Tiempos {
    usuario: AtomicU64,
    nucleo: AtomicU64,
    interrupcion: AtomicU64,
    inactivo: AtomicU64,
    huesped: AtomicU64,
}

/// Cuentas de eventos de una CPU.
#[repr(align(64))]
struct Cuentas {
    cambios: AtomicU64,
    fallos_pagina: AtomicU64,
    ipis: AtomicU64,
    tlb: AtomicU64,
}

/// Lo que el muestreador publica de cada CPU.
pub struct Derivados {
    /// Parte del último periodo en que la CPU no estuvo inactiva, en milésimas.
    pub ocupacion_pm: AtomicU32,
    pub usuario_pm: AtomicU32,
    pub nucleo_pm: AtomicU32,
    pub interrupcion_pm: AtomicU32,
    pub mhz: AtomicU32,
    pub cambios_por_s: AtomicU64,
    pub interrupciones_por_s: AtomicU64,
    pub llamadas_por_s: AtomicU64,
    pub fallos_pagina_por_s: AtomicU64,
    pub ipis_por_s: AtomicU64,
    pub tlb_por_s: AtomicU64,
}

/// Lecturas anteriores del muestreador (solo las toca la CPU dueña).
struct Previos {
    ns: AtomicI64,
    usuario: AtomicU64,
    nucleo: AtomicU64,
    interrupcion: AtomicU64,
    inactivo: AtomicU64,
    huesped: AtomicU64,
    cambios: AtomicU64,
    interrupciones: AtomicU64,
    llamadas: AtomicU64,
    fallos_pagina: AtomicU64,
    ipis: AtomicU64,
    tlb: AtomicU64,
    aperf: AtomicU64,
    mperf: AtomicU64,
}

impl Tiempos {
    const CERO: Tiempos = Tiempos {
        usuario: AtomicU64::new(0),
        nucleo: AtomicU64::new(0),
        interrupcion: AtomicU64::new(0),
        inactivo: AtomicU64::new(0),
        huesped: AtomicU64::new(0),
    };
}

impl Cuentas {
    const CERO: Cuentas = Cuentas {
        cambios: AtomicU64::new(0),
        fallos_pagina: AtomicU64::new(0),
        ipis: AtomicU64::new(0),
        tlb: AtomicU64::new(0),
    };
}

impl Derivados {
    const CERO: Derivados = Derivados {
        ocupacion_pm: AtomicU32::new(0),
        usuario_pm: AtomicU32::new(0),
        nucleo_pm: AtomicU32::new(0),
        interrupcion_pm: AtomicU32::new(0),
        mhz: AtomicU32::new(0),
        cambios_por_s: AtomicU64::new(0),
        interrupciones_por_s: AtomicU64::new(0),
        llamadas_por_s: AtomicU64::new(0),
        fallos_pagina_por_s: AtomicU64::new(0),
        ipis_por_s: AtomicU64::new(0),
        tlb_por_s: AtomicU64::new(0),
    };
}

impl Previos {
    const CERO: Previos = Previos {
        ns: AtomicI64::new(0),
        usuario: AtomicU64::new(0),
        nucleo: AtomicU64::new(0),
        interrupcion: AtomicU64::new(0),
        inactivo: AtomicU64::new(0),
        huesped: AtomicU64::new(0),
        cambios: AtomicU64::new(0),
        interrupciones: AtomicU64::new(0),
        llamadas: AtomicU64::new(0),
        fallos_pagina: AtomicU64::new(0),
        ipis: AtomicU64::new(0),
        tlb: AtomicU64::new(0),
        aperf: AtomicU64::new(0),
        mperf: AtomicU64::new(0),
    };
}

static TIEMPOS: PorCpu<Tiempos> = PorCpu([const { Tiempos::CERO }; MAX_CPUS]);
static CUENTAS: PorCpu<Cuentas> = PorCpu([const { Cuentas::CERO }; MAX_CPUS]);
static DERIVADOS: PorCpu<Derivados> = PorCpu([const { Derivados::CERO }; MAX_CPUS]);
static PREVIOS: PorCpu<Previos> = PorCpu([const { Previos::CERO }; MAX_CPUS]);
static MUESTREADORES: PorCpu<Temporizador> = PorCpu([const { Temporizador::new() }; MAX_CPUS]);

/// La CPU informa APERF y MPERF (CPUID 6, ECX bit 0).
static HAY_APERF: AtomicBool = AtomicBool::new(false);
/// Están en los registros de solo lectura de AMD.
static APERF_DE_AMD: AtomicBool = AtomicBool::new(false);

/// Prepara lo que no depende de cada CPU.
pub fn iniciar() {
    let hay = cpuid(0, 0).eax >= 6 && cpuid(6, 0).ecx & 1 != 0;
    // CPUID 0x80000007 EDX bit 10: AMD tiene la copia de solo lectura.
    let copia = cpuid(0x8000_0000, 0).eax >= 0x8000_0007 && cpuid(0x8000_0007, 0).edx & (1 << 10) != 0;
    let amd = crate::cpu::caracteristicas::caracteristicas().es_amd();
    APERF_DE_AMD.store(amd && copia, Ordering::Relaxed);
    HAY_APERF.store(hay, Ordering::Relaxed);
}

/// Suma `ns` al tiempo de la CPU `cpu` en `modo`.
#[inline]
pub fn contabilizar(cpu: usize, modo: Modo, ns: u64) {
    let Some(tiempos) = TIEMPOS.de(cpu) else {
        return;
    };
    let acumulador = match modo {
        Modo::Usuario => &tiempos.usuario,
        Modo::Nucleo => &tiempos.nucleo,
        Modo::Interrupcion => &tiempos.interrupcion,
        Modo::Inactivo => &tiempos.inactivo,
        Modo::Huesped => &tiempos.huesped,
    };
    acumulador.fetch_add(ns, Ordering::Relaxed);
}

/// Tiempo acumulado de la CPU `cpu` en `modo`, en ns.
pub fn tiempo(cpu: usize, modo: Modo) -> u64 {
    let Some(tiempos) = TIEMPOS.de(cpu) else {
        return 0;
    };
    match modo {
        Modo::Usuario => &tiempos.usuario,
        Modo::Nucleo => &tiempos.nucleo,
        Modo::Interrupcion => &tiempos.interrupcion,
        Modo::Inactivo => &tiempos.inactivo,
        Modo::Huesped => &tiempos.huesped,
    }
    .load(Ordering::Relaxed)
}

/// Cuenta un evento en la CPU que ejecuta.
#[inline]
pub fn contar(contador: Contador) {
    contar_n(contador, 1);
}

/// Cuenta `cantidad` eventos en la CPU que ejecuta.
#[inline]
pub fn contar_n(contador: Contador, cantidad: u64) {
    if percpu::id_para_candado() == u32::MAX {
        return;
    }
    let cuentas = CUENTAS.actual();
    let acumulador = match contador {
        Contador::CambiosContexto => &cuentas.cambios,
        Contador::FallosPagina => &cuentas.fallos_pagina,
        Contador::Ipis => &cuentas.ipis,
        Contador::VaciadosTlb => &cuentas.tlb,
    };
    acumulador.fetch_add(cantidad, Ordering::Relaxed);
}

/// Cuenta acumulada de un evento en la CPU `cpu`.
pub fn cuenta(cpu: usize, contador: Contador) -> u64 {
    let Some(cuentas) = CUENTAS.de(cpu) else {
        return 0;
    };
    match contador {
        Contador::CambiosContexto => &cuentas.cambios,
        Contador::FallosPagina => &cuentas.fallos_pagina,
        Contador::Ipis => &cuentas.ipis,
        Contador::VaciadosTlb => &cuentas.tlb,
    }
    .load(Ordering::Relaxed)
}

/// Lo que el muestreador publicó de la CPU `cpu`.
pub fn derivados(cpu: usize) -> Option<&'static Derivados> {
    DERIVADOS.de(cpu)
}

/// Arma el muestreador de la CPU que ejecuta.
pub fn iniciar_cpu() {
    let cpu = percpu::indice();
    toma_previos(cpu, reloj::monotonico());
    MUESTREADORES.0[cpu].armar(reloj::monotonico().saturating_add(PERIODO_NS), HOLGURA_NS, tic, cpu);
}

/// Disparo del muestreador de la CPU `cpu`.
fn tic(cpu: usize) {
    let ahora = reloj::monotonico();
    MUESTREADORES.0[cpu].armar(ahora.saturating_add(PERIODO_NS), HOLGURA_NS, tic, cpu);
    muestrear(cpu, ahora);
    pmu::plegar_periodico();
    if cpu == 0 {
        barra::dibujar();
    }
}

fn leer_aperf_mperf() -> (u64, u64) {
    if !HAY_APERF.load(Ordering::Relaxed) {
        return (0, 0);
    }
    if APERF_DE_AMD.load(Ordering::Relaxed) {
        (registros::leer_msr(msr::APERF), registros::leer_msr(msr::MPERF))
    } else {
        (registros::leer_msr(msr::APERF_ARQUITECTURAL), registros::leer_msr(msr::MPERF_ARQUITECTURAL))
    }
}

/// Guarda las lecturas actuales como base de la próxima comparación.
fn toma_previos(cpu: usize, ahora: i64) {
    let previos = &PREVIOS.0[cpu];
    previos.ns.store(ahora, Ordering::Relaxed);
    previos.usuario.store(tiempo(cpu, Modo::Usuario), Ordering::Relaxed);
    previos.nucleo.store(tiempo(cpu, Modo::Nucleo), Ordering::Relaxed);
    previos.interrupcion.store(tiempo(cpu, Modo::Interrupcion), Ordering::Relaxed);
    previos.inactivo.store(tiempo(cpu, Modo::Inactivo), Ordering::Relaxed);
    previos.huesped.store(tiempo(cpu, Modo::Huesped), Ordering::Relaxed);
    previos.cambios.store(cuenta(cpu, Contador::CambiosContexto), Ordering::Relaxed);
    previos.interrupciones.store(percpu::interrupciones_atendidas(cpu), Ordering::Relaxed);
    previos.llamadas.store(crate::llamadas::despacho::cantidad(cpu), Ordering::Relaxed);
    previos.fallos_pagina.store(cuenta(cpu, Contador::FallosPagina), Ordering::Relaxed);
    previos.ipis.store(cuenta(cpu, Contador::Ipis), Ordering::Relaxed);
    previos.tlb.store(cuenta(cpu, Contador::VaciadosTlb), Ordering::Relaxed);
    let (aperf, mperf) = leer_aperf_mperf();
    previos.aperf.store(aperf, Ordering::Relaxed);
    previos.mperf.store(mperf, Ordering::Relaxed);
}

/// Parte en milésimas de `parte` sobre `total` (acotada a 1000).
fn milesimas(parte: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    u32::try_from(u128::from(parte) * 1000 / u128::from(total)).map_or(1000, |valor| valor.min(1000))
}

/// Tasa por segundo de `delta` ocurridos en `ns` nanosegundos.
fn por_segundo(delta: u64, ns: u64) -> u64 {
    if ns == 0 {
        return 0;
    }
    u64::try_from(u128::from(delta) * 1_000_000_000 / u128::from(ns)).unwrap_or(u64::MAX)
}

/// Compara las lecturas de ahora con las de la vez anterior y publica los derivados.
fn muestrear(cpu: usize, ahora: i64) {
    let previos = &PREVIOS.0[cpu];
    let derivados = &DERIVADOS.0[cpu];
    let antes = previos.ns.load(Ordering::Relaxed);
    let ns = u64::try_from(ahora.saturating_sub(antes)).unwrap_or(0);
    if ns == 0 {
        return;
    }
    let delta = |actual: u64, previo: &AtomicU64| actual.wrapping_sub(previo.load(Ordering::Relaxed));
    let usuario = delta(tiempo(cpu, Modo::Usuario), &previos.usuario);
    let nucleo = delta(tiempo(cpu, Modo::Nucleo), &previos.nucleo);
    let interrupcion = delta(tiempo(cpu, Modo::Interrupcion), &previos.interrupcion);
    let inactivo = delta(tiempo(cpu, Modo::Inactivo), &previos.inactivo);
    let huesped = delta(tiempo(cpu, Modo::Huesped), &previos.huesped);
    let contabilizado = usuario.saturating_add(nucleo).saturating_add(interrupcion).saturating_add(inactivo).saturating_add(huesped);

    if contabilizado > 0 {
        // La base de la proporción es lo contabilizado: así un modo que se
        // cierra al cambiar de hilo y cae en el periodo siguiente no la pasa de 100 %.
        derivados.ocupacion_pm.store(1000 - milesimas(inactivo, contabilizado), Ordering::Relaxed);
        derivados.usuario_pm.store(milesimas(usuario.saturating_add(huesped), contabilizado), Ordering::Relaxed);
        derivados.nucleo_pm.store(milesimas(nucleo, contabilizado), Ordering::Relaxed);
        derivados.interrupcion_pm.store(milesimas(interrupcion, contabilizado), Ordering::Relaxed);
    } else {
        // Nadie está contabilizando tiempo: se usa la utilización del planificador (0..=1024).
        let utilizacion = u64::from(crate::tareas::planificador::utilizacion(cpu));
        derivados.ocupacion_pm.store(milesimas(utilizacion, 1024), Ordering::Relaxed);
        derivados.usuario_pm.store(0, Ordering::Relaxed);
        derivados.nucleo_pm.store(0, Ordering::Relaxed);
        derivados.interrupcion_pm.store(0, Ordering::Relaxed);
    }

    let cambios = cuenta(cpu, Contador::CambiosContexto);
    let interrupciones = percpu::interrupciones_atendidas(cpu);
    let llamadas = crate::llamadas::despacho::cantidad(cpu);
    let fallos = cuenta(cpu, Contador::FallosPagina);
    let ipis = cuenta(cpu, Contador::Ipis);
    let tlb = cuenta(cpu, Contador::VaciadosTlb);
    derivados.cambios_por_s.store(por_segundo(delta(cambios, &previos.cambios), ns), Ordering::Relaxed);
    derivados.interrupciones_por_s.store(por_segundo(delta(interrupciones, &previos.interrupciones), ns), Ordering::Relaxed);
    derivados.llamadas_por_s.store(por_segundo(delta(llamadas, &previos.llamadas), ns), Ordering::Relaxed);
    derivados.fallos_pagina_por_s.store(por_segundo(delta(fallos, &previos.fallos_pagina), ns), Ordering::Relaxed);
    derivados.ipis_por_s.store(por_segundo(delta(ipis, &previos.ipis), ns), Ordering::Relaxed);
    derivados.tlb_por_s.store(por_segundo(delta(tlb, &previos.tlb), ns), Ordering::Relaxed);

    if HAY_APERF.load(Ordering::Relaxed) {
        let (aperf, mperf) = leer_aperf_mperf();
        let da = delta(aperf, &previos.aperf);
        let dm = delta(mperf, &previos.mperf);
        if dm > 0 {
            let hertz = u128::from(reloj::frecuencia_tsc()) * u128::from(da) / u128::from(dm);
            derivados.mhz.store(u32::try_from(hertz / 1_000_000).unwrap_or(u32::MAX), Ordering::Relaxed);
        }
    }
    toma_previos(cpu, ahora);
}

/// Mediciones de la CPU `cpu` para `MedicionesCpu`, o `None` si no existe.
pub fn mediciones_cpu(cpu: usize) -> Option<MedicionesCpu> {
    let datos = percpu::de(cpu)?;
    let derivados = derivados(cpu)?;
    let latencias = crate::tareas::planificador::latencias(cpu);
    Some(MedicionesCpu {
        cpu: cpu as u32,
        apic: datos.id_apic(),
        frecuencia_mhz: derivados.mhz.load(Ordering::Relaxed),
        // El estado C no se mide: la pieza de energía lo conoce, no esta.
        estado_c: 0,
        tiempo_usuario_ns: tiempo(cpu, Modo::Usuario).saturating_add(tiempo(cpu, Modo::Huesped)),
        tiempo_nucleo_ns: tiempo(cpu, Modo::Nucleo),
        tiempo_inactivo_ns: tiempo(cpu, Modo::Inactivo),
        tiempo_interrupciones_ns: tiempo(cpu, Modo::Interrupcion),
        cambios_contexto: cuenta(cpu, Contador::CambiosContexto),
        interrupciones: percpu::interrupciones_atendidas(cpu),
        llamadas: crate::llamadas::despacho::cantidad(cpu),
        fallos_pagina: cuenta(cpu, Contador::FallosPagina),
        ipis: cuenta(cpu, Contador::Ipis),
        vaciados_tlb: cuenta(cpu, Contador::VaciadosTlb),
        hilos_listos: crate::tareas::planificador::hilos_listos(cpu),
        _relleno: 0,
        latencia_ns: latencias,
    })
}
