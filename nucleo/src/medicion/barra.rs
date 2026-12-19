//! La barra de mediciones: las dos filas de arriba de la pantalla.
//!
//! La dibuja la CPU 0 al final de su muestreo, una vez por segundo, con lo que
//! las CPU ya publicaron (`tiempos::derivados`): no mide nada ella misma salvo
//! su propio costo, que muestra en la fila 0 ("barra N µs").
//!
//! - **Fila 0**: versión, tiempo encendido, memoria usada y total, procesos e
//!   hilos, uso de CPU promedio (con el reparto usuario/núcleo/interrupciones),
//!   y las tasas por segundo de cambios de contexto, interrupciones, llamadas y
//!   fallos de página.
//! - **Fila 1**: uso de cada CPU, latencia de despertar (p99 y máxima),
//!   IPI y vaciados de TLB por segundo, frecuencia, y cuánto tardaron en
//!   arrancar el cargador y el núcleo. Su color va de verde a rojo según la CPU
//!   más cargada.
//!
//! El texto es ASCII salvo `µ`: la fuente de la consola no tiene bloques ni
//! barras de caja. Nunca dibuja si hay un fallo en curso ni si la opción
//! `barra=no` la apagó. La consola solo permite un color por fila.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::{arranque_cargador_ns, arranque_nucleo_ns, tiempos};
use crate::consola::{self, Color};
use crate::cpu::percpu;
use crate::cpu::registros;
use crate::fallos::buffer::Buf;
use crate::memoria::fisica;
use crate::reloj;

static ACTIVA: AtomicBool = AtomicBool::new(true);
/// Costo de la última vez que se dibujó, en µs.
static COSTO_US: AtomicU64 = AtomicU64::new(0);

const MAX_CPUS_MOSTRADAS: usize = 64;

/// Lee la opción `barra` del arranque (`barra=no` la apaga).
pub fn iniciar() {
    if crate::opciones::opcion("barra").is_some_and(|valor| valor == "no") {
        ACTIVA.store(false, Ordering::Relaxed);
    }
}

/// `true` si la barra se dibuja.
pub fn activa() -> bool {
    ACTIVA.load(Ordering::Relaxed)
}

/// Escribe una duración en ns como `N µs`, `N.N ms` o `N.N s`.
fn duracion(w: &mut dyn Write, ns: u64) {
    let _ = if ns < 10_000 {
        write!(w, "{ns} ns")
    } else if ns < 1_000_000 {
        write!(w, "{} µs", ns / 1000)
    } else if ns < 1_000_000_000 {
        write!(w, "{}.{} ms", ns / 1_000_000, (ns / 100_000) % 10)
    } else {
        write!(w, "{}.{} s", ns / 1_000_000_000, (ns / 100_000_000) % 10)
    };
}

fn color_de_nivel(maximo_pm: u32) -> Color {
    if maximo_pm < 500 {
        consola::rgb(150, 235, 150)
    } else if maximo_pm < 850 {
        consola::rgb(245, 220, 110)
    } else {
        consola::rgb(255, 125, 125)
    }
}

/// Dibuja las dos filas con lo último que publicó el muestreador.
pub fn dibujar() {
    if !activa() || crate::fallos::en_curso() {
        return;
    }
    let inicio = registros::leer_tsc();
    let cantidad = percpu::cantidad().max(1);

    // Agregados de todas las CPU.
    let mut suma_ocupacion = 0u64;
    let mut suma_usuario = 0u64;
    let mut suma_nucleo = 0u64;
    let mut suma_interrupcion = 0u64;
    let mut maxima_pm = 0u32;
    let mut maximos_mhz = 0u32;
    let mut cambios = 0u64;
    let mut interrupciones = 0u64;
    let mut llamadas = 0u64;
    let mut fallos = 0u64;
    let mut ipis = 0u64;
    let mut tlb = 0u64;
    let mut p99 = 0u64;
    let mut maxima_latencia = 0u64;
    for cpu in 0..cantidad {
        let Some(d) = tiempos::derivados(cpu) else {
            continue;
        };
        let ocupacion = d.ocupacion_pm.load(Ordering::Relaxed);
        suma_ocupacion += u64::from(ocupacion);
        suma_usuario += u64::from(d.usuario_pm.load(Ordering::Relaxed));
        suma_nucleo += u64::from(d.nucleo_pm.load(Ordering::Relaxed));
        suma_interrupcion += u64::from(d.interrupcion_pm.load(Ordering::Relaxed));
        maxima_pm = maxima_pm.max(ocupacion);
        maximos_mhz = maximos_mhz.max(d.mhz.load(Ordering::Relaxed));
        cambios += d.cambios_por_s.load(Ordering::Relaxed);
        interrupciones += d.interrupciones_por_s.load(Ordering::Relaxed);
        llamadas += d.llamadas_por_s.load(Ordering::Relaxed);
        fallos += d.fallos_pagina_por_s.load(Ordering::Relaxed);
        ipis += d.ipis_por_s.load(Ordering::Relaxed);
        tlb += d.tlb_por_s.load(Ordering::Relaxed);
        let latencias = crate::tareas::planificador::latencias(cpu);
        p99 = p99.max(latencias[2]);
        maxima_latencia = maxima_latencia.max(latencias[3]);
    }
    let n = cantidad as u64;
    let porcentaje = |suma: u64| suma / n / 10;

    let estadisticas = fisica::estadisticas();
    let total_mib = estadisticas.paginas_totales * 4 / 1024;
    let usada_mib = estadisticas.paginas_totales.saturating_sub(estadisticas.paginas_libres) * 4 / 1024;
    let segundos = reloj::monotonico().max(0) as u64 / 1_000_000_000;

    // Fila 0.
    let mut fila0: Buf<512> = Buf::nuevo();
    let _ = write!(
        fila0,
        " Nuvarok {}  | {:02}:{:02}:{:02}  | mem {}/{} MiB  | proc {} hilos {}  | CPU {}% (u {} n {} i {})  | cs {}/s irq {}/s sys {}/s pf {}/s  | barra {} µs",
        env!("CARGO_PKG_VERSION"),
        segundos / 3600,
        (segundos / 60) % 60,
        segundos % 60,
        usada_mib,
        total_mib,
        crate::tareas::cantidad_procesos(),
        crate::tareas::cantidad_hilos(),
        porcentaje(suma_ocupacion),
        porcentaje(suma_usuario),
        porcentaje(suma_nucleo),
        porcentaje(suma_interrupcion),
        cambios,
        interrupciones,
        llamadas,
        fallos,
        COSTO_US.load(Ordering::Relaxed)
    );

    // Fila 1.
    let mut fila1: Buf<512> = Buf::nuevo();
    let _ = fila1.write_str(" ");
    for cpu in 0..cantidad.min(MAX_CPUS_MOSTRADAS) {
        let pm = tiempos::derivados(cpu).map_or(0, |d| d.ocupacion_pm.load(Ordering::Relaxed));
        let _ = write!(fila1, "C{cpu} {}% ", pm / 10);
    }
    let _ = fila1.write_str(" | lat p99 ");
    duracion(&mut fila1, p99);
    let _ = fila1.write_str(" max ");
    duracion(&mut fila1, maxima_latencia);
    let _ = write!(fila1, "  | IPI {ipis}/s TLB {tlb}/s");
    if maximos_mhz > 0 {
        let _ = write!(fila1, "  | {}.{:02} GHz", maximos_mhz / 1000, (maximos_mhz % 1000) / 10);
    }
    let _ = fila1.write_str("  | arranque: cargador ");
    duracion(&mut fila1, arranque_cargador_ns());
    let _ = fila1.write_str(" núcleo ");
    duracion(&mut fila1, arranque_nucleo_ns());

    // Una última comprobación: si otra CPU empezó un fallo mientras se armaba el texto, no se dibuja.
    if crate::fallos::en_curso() {
        return;
    }
    let fondo = consola::rgb(18, 28, 56);
    if consola::barra_escribir(0, fila0.texto(), consola::rgb(225, 230, 240), fondo) {
        consola::barra_escribir(1, fila1.texto(), color_de_nivel(maxima_pm), fondo);
    }

    let ciclos = registros::leer_tsc().saturating_sub(inicio);
    COSTO_US.store(reloj::tsc_a_ns(ciclos) / 1000, Ordering::Relaxed);
}
