//! La forma del árbol de estadísticas y de dónde sale cada valor.
//!
//! Cada hoja es una función que mira un contador del núcleo en el momento de
//! leer: no guarda nada. Los macros de abajo arman la función y el nodo en una
//! sola línea; el cuerpo de cada hoja es la expresión que da el valor. Dentro
//! de una hoja no se puede tomar un candado con `lock()`: lo que está bajo
//! candado se pide con las funciones `*_sin_esperar` (que dan `DebeEsperar` si
//! está tomado), y el resto son contadores atómicos.

use core::sync::atomic::Ordering::Relaxed;

use comun::estadisticas::Escritor;
use comun::llamadas::{Error, VERSION_INTERFAZ, estado_hilo};

use super::dinamicos::{APARATOS, CPUS, CPUS_TRAZA, ESTADOS_C, GRUPOS, HILOS, PROCESOS};
use super::{Contexto, Hijos, Nodo, Valor};
use crate::aparatos::pci::TipoBar;
use crate::cpu::percpu;
use crate::medicion::tiempos::{self, Derivados};
use crate::medicion::{self, Contador, Modo, traza};
use crate::energia::EstadisticaEstadoC;
use crate::memoria::fisica::{self, EstadoMarco, EstadisticasFisica};
use crate::memoria::presion::{self, Nivel};
use crate::memoria::{self, PAGINA, respaldo};
use crate::tareas::{self, planificador};
use crate::{aparatos, energia, llamadas, registro, reloj};

// --- Macros ---------------------------------------------------------------------------------
//
// `natural!(|c| expr)`: valor entero a partir de un `u64`; `entero!`: de un
// `i64`; `texto!`: de un `&str`; `booleano!`: de un `bool`; `naturales!`: lista
// de enteros a partir de un arreglo o un slice de `u64`; `calcular!(|c, s| …)`:
// el cuerpo escribe en `s` lo que quiera y devuelve `Result<(), Error>`.
// Todos dan un `Valor`. `c` es el `Contexto` con lo que eligió la ruta.

macro_rules! natural {
    (|$c:ident| $e:expr) => {{
        fn calcular($c: &Contexto, salida: &mut Escritor) -> Result<(), Error> {
            salida.natural($e);
            Ok(())
        }
        calcular as Valor
    }};
}

macro_rules! entero {
    (|$c:ident| $e:expr) => {{
        fn calcular($c: &Contexto, salida: &mut Escritor) -> Result<(), Error> {
            salida.entero($e);
            Ok(())
        }
        calcular as Valor
    }};
}

macro_rules! texto {
    (|$c:ident| $e:expr) => {{
        fn calcular($c: &Contexto, salida: &mut Escritor) -> Result<(), Error> {
            salida.texto($e);
            Ok(())
        }
        calcular as Valor
    }};
}

macro_rules! booleano {
    (|$c:ident| $e:expr) => {{
        fn calcular($c: &Contexto, salida: &mut Escritor) -> Result<(), Error> {
            salida.booleano($e);
            Ok(())
        }
        calcular as Valor
    }};
}

macro_rules! naturales {
    (|$c:ident| $e:expr) => {{
        fn calcular($c: &Contexto, salida: &mut Escritor) -> Result<(), Error> {
            salida.lista_naturales(&$e);
            Ok(())
        }
        calcular as Valor
    }};
}

macro_rules! calcular {
    (|$c:ident, $s:ident| $cuerpo:expr) => {{
        fn calcular($c: &Contexto, $s: &mut Escritor) -> Result<(), Error> {
            $cuerpo
        }
        calcular as Valor
    }};
}

/// Hoja: un nodo con valor y sin hijos.
macro_rules! hoja {
    ($nombre:literal, $valor:expr) => {
        Nodo { nombre: $nombre, valor: Some($valor), hijos: Hijos::Ninguno }
    };
}

/// Rama: un nodo sin valor con hijos fijos.
macro_rules! rama {
    ($nombre:literal, [$($hijo:expr),* $(,)?]) => {
        Nodo { nombre: $nombre, valor: None, hijos: Hijos::Fijos(&[$($hijo),*]) }
    };
}

/// Nodo cuyos hijos dependen de lo que haya (`Dinamico`), con valor propio o sin él.
macro_rules! dinamica {
    ($nombre:literal, $valor:expr, $nivel:expr) => {
        Nodo { nombre: $nombre, valor: $valor, hijos: Hijos::Dinamicos($nivel) }
    };
}

// --- Ayudas ----------------------------------------------------------------------------------

/// Suma de `f(cpu)` sobre todas las CPU.
fn suma_cpus(f: impl Fn(usize) -> u64) -> u64 {
    (0..percpu::cantidad()).map(f).fold(0u64, u64::saturating_add)
}

/// Lo que el muestreador publicó de la CPU del contexto.
fn derivados(c: &Contexto) -> Result<&'static Derivados, Error> {
    tiempos::derivados(c.cpu).ok_or(Error::NoEncontrado)
}

fn fisica_ahora() -> EstadisticasFisica {
    fisica::estadisticas()
}

fn pagina_estado(estado: EstadoMarco) -> u64 {
    fisica_ahora().por_estado[estado as usize]
}

fn nombre_estado_hilo(estado: u32) -> &'static str {
    match estado {
        estado_hilo::NUEVO => "nuevo",
        estado_hilo::LISTO => "listo",
        estado_hilo::CORRIENDO => "corriendo",
        estado_hilo::BLOQUEADO => "bloqueado",
        estado_hilo::SUSPENDIDO => "suspendido",
        estado_hilo::EN_EXCEPCION => "en_excepcion",
        estado_hilo::TERMINADO => "terminado",
        _ => "desconocido",
    }
}

fn nombre_nivel_presion(nivel: Nivel) -> &'static str {
    match nivel {
        Nivel::Normal => "normal",
        Nivel::Presion => "presion",
        Nivel::Critica => "critica",
    }
}

// --- La raíz -----------------------------------------------------------------------------------

pub static RAIZ: Nodo = rama!("", [
    rama!("sistema", [
        hoja!("tiempo_encendido_ns", natural!(|_c| reloj::monotonico().max(0) as u64)),
        hoja!("version_interfaz", natural!(|_c| u64::from(VERSION_INTERFAZ))),
        hoja!("cpus", natural!(|_c| percpu::cantidad() as u64)),
        hoja!("cpus_en_linea", natural!(|_c| suma_cpus(|cpu| u64::from(percpu::de(cpu).is_some_and(|d| d.en_linea()))))),
        hoja!("procesos", natural!(|_c| u64::from(tareas::cantidad_procesos()))),
        hoja!("hilos", natural!(|_c| u64::from(tareas::cantidad_hilos()))),
        hoja!("llamadas", natural!(|_c| suma_cpus(llamadas::despacho::cantidad))),
        hoja!("arranque_cargador_ns", natural!(|_c| medicion::arranque_cargador_ns())),
        hoja!("arranque_nucleo_ns", natural!(|_c| medicion::arranque_nucleo_ns())),
    ]),
    dinamica!("cpu", Some(natural!(|_c| percpu::cantidad() as u64)), &CPUS),
    rama!("planificador", [
        hoja!("cambios", natural!(|_c| suma_cpus(|cpu| tiempos::cuenta(cpu, Contador::CambiosContexto)))),
        hoja!("hilos_listos", natural!(|_c| suma_cpus(|cpu| u64::from(planificador::hilos_listos(cpu))))),
        hoja!("latencia_maxima_ns", natural!(|_c| (0..percpu::cantidad()).map(|cpu| planificador::latencias(cpu)[3]).max().unwrap_or(0))),
        hoja!("utilizacion", calcular!(|_c, salida| {
            salida.lista(percpu::cantidad());
            for cpu in 0..percpu::cantidad() {
                salida.natural(u64::from(planificador::utilizacion(cpu)));
            }
            Ok(())
        })),
    ]),
    rama!("memoria", [
        hoja!("total", natural!(|_c| memoria::estadisticas_sin_esperar().total)),
        hoja!("libre", natural!(|_c| memoria::estadisticas_sin_esperar().libre)),
        hoja!("nucleo", natural!(|_c| memoria::estadisticas_sin_esperar().nucleo)),
        hoja!("tablas_paginas", natural!(|_c| memoria::estadisticas_sin_esperar().tablas_paginas)),
        hoja!("recuperable", natural!(|_c| memoria::estadisticas_sin_esperar().recuperable)),
        hoja!("tamano_pagina", natural!(|_c| PAGINA)),
        hoja!("listas_cpu", natural!(|_c| fisica_ahora().paginas_en_listas_cpu * PAGINA)),
        rama!("zonas", [
            rama!("dma32", [
                hoja!("libre", natural!(|_c| fisica_ahora().paginas_libres_dma32 * PAGINA)),
                hoja!("total", natural!(|_c| fisica_ahora().paginas_totales_dma32 * PAGINA)),
            ]),
            rama!("normal", [
                hoja!("libre", natural!(|_c| fisica_ahora().paginas_libres_normal * PAGINA)),
                hoja!("total", natural!(|_c| fisica_ahora().paginas_totales_normal * PAGINA)),
            ]),
        ]),
        rama!("emergencia", [
            hoja!("actual", natural!(|_c| fisica_ahora().paginas_emergencia * PAGINA)),
            hoja!("objetivo", natural!(|_c| fisica_ahora().paginas_emergencia_objetivo * PAGINA)),
        ]),
        rama!("paginas", [
            hoja!("cache_cpu", natural!(|_c| pagina_estado(EstadoMarco::CacheCpu))),
            hoja!("nucleo", natural!(|_c| pagina_estado(EstadoMarco::Nucleo))),
            hoja!("tablas_paginas", natural!(|_c| pagina_estado(EstadoMarco::TablasPaginas))),
            hoja!("monton", natural!(|_c| pagina_estado(EstadoMarco::Monton))),
            hoja!("objeto_memoria", natural!(|_c| pagina_estado(EstadoMarco::ObjetoMemoria))),
            hoja!("fijada", natural!(|_c| pagina_estado(EstadoMarco::Fijada))),
            hoja!("reservada", natural!(|_c| pagina_estado(EstadoMarco::Reservada))),
            hoja!("arranque", natural!(|_c| pagina_estado(EstadoMarco::Arranque))),
            hoja!("retenida", natural!(|_c| pagina_estado(EstadoMarco::Retenida))),
            hoja!("emergencia", natural!(|_c| pagina_estado(EstadoMarco::Emergencia))),
        ]),
        rama!("presion", [
            hoja!("nivel", natural!(|_c| presion::nivel() as u64)),
            hoja!("nivel_nombre", texto!(|_c| nombre_nivel_presion(presion::nivel()))),
            hoja!("recuperadas", natural!(|_c| presion::paginas_recuperadas())),
            hoja!("revisiones", natural!(|_c| presion::revisiones())),
        ]),
        rama!("respaldo", [
            hoja!("respaldos", natural!(|_c| respaldo::resumen_sin_esperar()?.respaldos)),
            hoja!("ranuras", natural!(|_c| respaldo::resumen_sin_esperar()?.ranuras)),
            hoja!("ocupadas", natural!(|_c| respaldo::resumen_sin_esperar()?.ocupadas)),
            hoja!("guardando", natural!(|_c| respaldo::en_vuelo().0)),
            hoja!("cargando", natural!(|_c| respaldo::en_vuelo().1)),
            hoja!("guardadas", natural!(|_c| respaldo::resumen_sin_esperar()?.guardadas)),
            hoja!("cargadas", natural!(|_c| respaldo::resumen_sin_esperar()?.cargadas)),
            hoja!("soltadas", natural!(|_c| respaldo::resumen_sin_esperar()?.soltadas)),
            hoja!("canceladas", natural!(|_c| respaldo::canceladas())),
            hoja!("perdidas", natural!(|_c| respaldo::perdidas())),
            hoja!("fallos_guardar", natural!(|_c| respaldo::resumen_sin_esperar()?.fallos_guardar)),
            hoja!("fallos_cargar", natural!(|_c| respaldo::resumen_sin_esperar()?.fallos_cargar)),
            rama!("politica", [
                hoja!("empezar_milesimas", natural!(|_c| u64::from(respaldo::politica().empezar_milesimas))),
                hoja!("parar_milesimas", natural!(|_c| u64::from(respaldo::politica().parar_milesimas))),
                hoja!("preferencia_anonimas", natural!(|_c| u64::from(respaldo::politica().preferencia_anonimas))),
                hoja!("maximo_en_vuelo", natural!(|_c| u64::from(respaldo::politica().maximo_en_vuelo))),
                hoja!("lectura_adelantada", natural!(|_c| u64::from(respaldo::politica().lectura_adelantada))),
            ]),
        ]),
    ]),
    dinamica!("procesos", Some(natural!(|_c| u64::from(tareas::cantidad_procesos()))), &PROCESOS),
    dinamica!("grupos", Some(natural!(|_c| tareas::grupos_sin_esperar()?.len() as u64)), &GRUPOS),
    dinamica!("aparatos", Some(natural!(|_c| aparatos::funciones().count() as u64)), &APARATOS),
    rama!("interrupciones", [
        hoja!("atendidas", natural!(|_c| suma_cpus(percpu::interrupciones_atendidas))),
        hoja!("vectores_usuario", natural!(|_c| aparatos::interrupcion::vectores_reservados() as u64)),
        hoja!("ranuras_ocupadas", calcular!(|_c, salida| {
            salida.lista(percpu::cantidad());
            for cpu in 0..percpu::cantidad() {
                salida.natural(u64::from(aparatos::interrupcion::ranuras_ocupadas(cpu)));
            }
            Ok(())
        })),
        hoja!("sci", natural!(|_c| energia::sci_atendidas())),
    ]),
    rama!("energia", [
        hoja!("control_frecuencia", natural!(|_c| u64::from(energia::resumen_frecuencia().0))),
        hoja!("frecuencia_minima_mhz", natural!(|_c| u64::from(energia::resumen_frecuencia().1))),
        hoja!("frecuencia_nominal_mhz", natural!(|_c| u64::from(energia::resumen_frecuencia().2))),
        hoja!("frecuencia_maxima_mhz", natural!(|_c| u64::from(energia::resumen_frecuencia().3))),
        rama!("politica", [
            hoja!("modo", natural!(|_c| u64::from(energia::politica().modo))),
            hoja!("valor", natural!(|_c| u64::from(energia::politica().valor))),
            hoja!("preferencia", natural!(|_c| u64::from(energia::politica().preferencia))),
        ]),
        hoja!("temperatura_mc", calcular!(|_c, salida| {
            match energia::ultima_lectura_mc() {
                Some((milesimas, _)) => salida.entero(i64::from(milesimas)),
                None => salida.nada(),
            }
            Ok(())
        })),
        hoja!("temperatura_edad_ns", calcular!(|_c, salida| {
            match energia::ultima_lectura_mc() {
                Some((_, instante)) => salida.natural(reloj::monotonico().saturating_sub(instante).max(0) as u64),
                None => salida.nada(),
            }
            Ok(())
        })),
    ]),
    rama!("traza", [
        hoja!("categorias_activas", natural!(|_c| traza::activas())),
        hoja!("eventos_por_cpu", natural!(|_c| traza::EVENTOS_POR_CPU as u64)),
        hoja!("bytes_por_evento", natural!(|_c| traza::BYTES_EVENTO as u64)),
        dinamica!("cpu", None, &CPUS_TRAZA),
    ]),
    rama!("registro", [
        hoja!("entradas", natural!(|_c| registro::estadisticas().entradas)),
        hoja!("perdidos", natural!(|_c| registro::estadisticas().perdidas)),
        hoja!("bytes_usados", natural!(|_c| registro::estadisticas().bytes_usados)),
        hoja!("capacidad", natural!(|_c| registro::estadisticas().capacidad)),
        hoja!("previo_bytes", natural!(|_c| registro::estadisticas().previo_bytes)),
        hoja!("persistente", booleano!(|_c| registro::estadisticas().persistente)),
    ]),
]);

// --- cpu/<n> -----------------------------------------------------------------------------------

/// `cpu/<n>`: lo mismo que entregan `MedicionesCpu` y el muestreador, nodo por nodo.
pub static CPU: Nodo = rama!("<n>", [
    hoja!("apic", natural!(|c| percpu::de(c.cpu).map_or(0, |d| u64::from(d.id_apic())))),
    hoja!("en_linea", booleano!(|c| percpu::de(c.cpu).is_some_and(|d| d.en_linea()))),
    hoja!("frecuencia_mhz", natural!(|c| u64::from(derivados(c)?.mhz.load(Relaxed)))),
    // Como `MedicionesCpu`: el tiempo del huésped cuenta como de usuario.
    hoja!("tiempo_usuario_ns", natural!(|c| tiempos::tiempo(c.cpu, Modo::Usuario).saturating_add(tiempos::tiempo(c.cpu, Modo::Huesped)))),
    hoja!("tiempo_huesped_ns", natural!(|c| tiempos::tiempo(c.cpu, Modo::Huesped))),
    hoja!("tiempo_nucleo_ns", natural!(|c| tiempos::tiempo(c.cpu, Modo::Nucleo))),
    hoja!("tiempo_inactivo_ns", natural!(|c| tiempos::tiempo(c.cpu, Modo::Inactivo))),
    hoja!("tiempo_interrupciones_ns", natural!(|c| tiempos::tiempo(c.cpu, Modo::Interrupcion))),
    hoja!("cambios_contexto", natural!(|c| tiempos::cuenta(c.cpu, Contador::CambiosContexto))),
    hoja!("interrupciones", natural!(|c| percpu::interrupciones_atendidas(c.cpu))),
    hoja!("llamadas", natural!(|c| llamadas::despacho::cantidad(c.cpu))),
    hoja!("fallos_pagina", natural!(|c| tiempos::cuenta(c.cpu, Contador::FallosPagina))),
    hoja!("ipis", natural!(|c| tiempos::cuenta(c.cpu, Contador::Ipis))),
    hoja!("vaciados_tlb", natural!(|c| tiempos::cuenta(c.cpu, Contador::VaciadosTlb))),
    hoja!("hilos_listos", natural!(|c| u64::from(planificador::hilos_listos(c.cpu)))),
    hoja!("utilizacion", natural!(|c| u64::from(planificador::utilizacion(c.cpu)))),
    // Percentiles 50, 90 y 99 y máximo de la latencia de despertar a correr.
    hoja!("latencia_ns", naturales!(|c| planificador::latencias(c.cpu))),
    hoja!("ocupacion_pm", natural!(|c| u64::from(derivados(c)?.ocupacion_pm.load(Relaxed)))),
    hoja!("usuario_pm", natural!(|c| u64::from(derivados(c)?.usuario_pm.load(Relaxed)))),
    hoja!("nucleo_pm", natural!(|c| u64::from(derivados(c)?.nucleo_pm.load(Relaxed)))),
    hoja!("interrupcion_pm", natural!(|c| u64::from(derivados(c)?.interrupcion_pm.load(Relaxed)))),
    rama!("por_segundo", [
        hoja!("cambios_contexto", natural!(|c| derivados(c)?.cambios_por_s.load(Relaxed))),
        hoja!("interrupciones", natural!(|c| derivados(c)?.interrupciones_por_s.load(Relaxed))),
        hoja!("llamadas", natural!(|c| derivados(c)?.llamadas_por_s.load(Relaxed))),
        hoja!("fallos_pagina", natural!(|c| derivados(c)?.fallos_pagina_por_s.load(Relaxed))),
        hoja!("ipis", natural!(|c| derivados(c)?.ipis_por_s.load(Relaxed))),
        hoja!("vaciados_tlb", natural!(|c| derivados(c)?.tlb_por_s.load(Relaxed))),
    ]),
    // Tipo del estado C en que está ahora (0 = trabajando).
    hoja!("estado_c", natural!(|c| energia::estadisticas_reposo(c.cpu).map_or(0, |(_, _, actual)| u64::from(actual)))),
    hoja!("rendimiento_pedido", natural!(|c| u64::from(energia::rendimiento_pedido(c.cpu)))),
    dinamica!("reposo", Some(natural!(|c| energia::estadisticas_reposo(c.cpu).map_or(0, |(_, cantidad, _)| cantidad as u64))), &ESTADOS_C),
]);

/// `cpu/<n>/reposo/<i>`: un estado C de la CPU, del más somero al más hondo.
pub static ESTADO_C: Nodo = rama!("<i>", [
    hoja!("tipo", natural!(|c| estado_c(c)?.tipo.into())),
    hoja!("latencia_ns", natural!(|c| estado_c(c)?.latencia_ns)),
    hoja!("entradas", natural!(|c| estado_c(c)?.entradas)),
    hoja!("tiempo_ns", natural!(|c| estado_c(c)?.tiempo_ns)),
    hoja!("intercepciones", natural!(|c| estado_c(c)?.intercepciones)),
]);

fn estado_c(c: &Contexto) -> Result<EstadisticaEstadoC, Error> {
    let (estados, cantidad, _) = energia::estadisticas_reposo(c.cpu).ok_or(Error::NoEncontrado)?;
    if c.indice >= cantidad {
        return Err(Error::NoEncontrado);
    }
    Ok(estados[c.indice])
}

/// `traza/cpu/<n>`: el anillo de eventos de la CPU.
pub static CPU_TRAZA: Nodo = rama!("<n>", [
    hoja!("con_anillo", booleano!(|c| anillo(c)?.con_anillo)),
    hoja!("escritos", natural!(|c| anillo(c)?.escritos)),
    hoja!("leidos", natural!(|c| anillo(c)?.leidos)),
    hoja!("pisados", natural!(|c| anillo(c)?.pisados)),
]);

fn anillo(c: &Contexto) -> Result<traza::EstadisticasAnillo, Error> {
    traza::estadisticas_anillo(c.cpu).ok_or(Error::NoEncontrado)
}

// --- procesos/<id> ---------------------------------------------------------------------------------

/// `procesos/<id>`.
pub static PROCESO: Nodo = rama!("<id>", [
    hoja!("nombre", texto!(|c| c.proceso()?.nombre())),
    hoja!("terminado", booleano!(|c| c.proceso()?.esta_terminado())),
    hoja!("iniciado", booleano!(|c| c.proceso()?.iniciado())),
    hoja!("del_nucleo", booleano!(|c| c.proceso()?.es_del_nucleo())),
    hoja!("codigo_salida", entero!(|c| c.proceso()?.info_sin_esperar()?.codigo_salida)),
    hoja!("grupo", natural!(|c| c.proceso()?.grupo().id())),
    hoja!("tiempo_usuario_ns", natural!(|c| c.proceso()?.info_sin_esperar()?.tiempo_usuario_ns)),
    hoja!("tiempo_nucleo_ns", natural!(|c| c.proceso()?.info_sin_esperar()?.tiempo_nucleo_ns)),
    hoja!("fallos_pagina", natural!(|c| c.proceso()?.info_sin_esperar()?.fallos_pagina)),
    hoja!("manijas", natural!(|c| c.proceso()?.manijas().cantidad_sin_esperar()? as u64)),
    // Su valor es cuántos hilos tiene; cada uno es un hijo.
    dinamica!("hilos", Some(natural!(|c| u64::from(c.proceso()?.info_sin_esperar()?.hilos))), &HILOS),
]);

/// `procesos/<id>/hilos/<id>`: lo mismo que entrega `HiloInfo`, nodo por nodo.
pub static HILO: Nodo = rama!("<id>", [
    hoja!("nombre", texto!(|c| c.hilo()?.nombre())),
    hoja!("del_nucleo", booleano!(|c| c.hilo()?.es_del_nucleo())),
    hoja!("estado", natural!(|c| u64::from(c.hilo()?.info_sin_esperar()?.estado))),
    hoja!("estado_nombre", texto!(|c| nombre_estado_hilo(c.hilo()?.info_sin_esperar()?.estado))),
    hoja!("cpu", natural!(|c| u64::from(c.hilo()?.info_sin_esperar()?.cpu))),
    hoja!("tiempo_usuario_ns", natural!(|c| c.hilo()?.info_sin_esperar()?.tiempo_usuario_ns)),
    hoja!("tiempo_huesped_ns", natural!(|c| c.hilo()?.info_sin_esperar()?.tiempo_huesped_ns)),
    hoja!("tiempo_nucleo_ns", natural!(|c| c.hilo()?.info_sin_esperar()?.tiempo_nucleo_ns)),
    hoja!("cambios_contexto", natural!(|c| c.hilo()?.info_sin_esperar()?.cambios_contexto)),
    hoja!("clase", natural!(|c| u64::from(c.hilo()?.info_sin_esperar()?.clase))),
    hoja!("prioridad", entero!(|c| i64::from(c.hilo()?.info_sin_esperar()?.valor_prioridad))),
]);

// --- grupos/<id> ------------------------------------------------------------------------------------

/// `grupos/<id>`: lo mismo que entrega `GrupoInfo`, más los límites y las manijas.
pub static GRUPO: Nodo = rama!("<id>", [
    hoja!("padre", natural!(|c| c.grupo()?.padre().map_or(0, |p| p.id()))),
    hoja!("terminado", booleano!(|c| c.grupo()?.esta_terminado())),
    hoja!("procesos", natural!(|c| u64::from(c.grupo()?.info().procesos))),
    hoja!("hilos", natural!(|c| u64::from(c.grupo()?.info().hilos))),
    hoja!("manijas", natural!(|c| c.grupo()?.manijas_abiertas())),
    hoja!("memoria", natural!(|c| c.grupo()?.info().memoria)),
    hoja!("memoria_maxima", natural!(|c| c.grupo()?.info().memoria_maxima)),
    hoja!("memoria_guardada", natural!(|c| c.grupo()?.memoria_guardada())),
    // Sin límite se ve como `i64::MAX`.
    hoja!("limite_memoria_blando", natural!(|c| c.grupo()?.limite_memoria_blando())),
    hoja!("limite_memoria_duro", natural!(|c| c.grupo()?.limite_memoria_duro())),
    hoja!("tiempo_cpu_ns", natural!(|c| c.grupo()?.info().tiempo_cpu_ns)),
    hoja!("limitaciones_cpu", natural!(|c| c.grupo()?.info().limitaciones_cpu)),
]);

// --- aparatos/<ruta> ----------------------------------------------------------------------------------

/// El primer número de cada BAR en `bars`.
fn tipo_bar(tipo: TipoBar) -> u64 {
    match tipo {
        TipoBar::Ninguno => 0,
        TipoBar::Memoria32 => 1,
        TipoBar::Memoria64 => 2,
        TipoBar::Es => 3,
        TipoBar::Superior => 4,
    }
}

/// `aparatos/<ruta>`: una función PCI. Su valor es el de `InfoAparato` que no cambia; lo
/// que cambia (entrega, interrupciones, fallos de DMA) se lee al momento.
pub static APARATO: Nodo = rama!("<ruta>", [
    hoja!("fabricante", natural!(|c| u64::from(c.funcion()?.fabricante))),
    hoja!("aparato", natural!(|c| u64::from(c.funcion()?.aparato))),
    hoja!("clase", natural!(|c| u64::from(c.funcion()?.clase))),
    hoja!("subclase", natural!(|c| u64::from(c.funcion()?.subclase))),
    hoja!("interfaz", natural!(|c| u64::from(c.funcion()?.interfaz))),
    hoja!("revision", natural!(|c| u64::from(c.funcion()?.revision))),
    hoja!("subsistema_fabricante", natural!(|c| u64::from(c.funcion()?.subsistema_fabricante))),
    hoja!("subsistema", natural!(|c| u64::from(c.funcion()?.subsistema))),
    // La ruta del puente del que cuelga; nada si cuelga del bus raíz.
    hoja!("padre", calcular!(|c, salida| {
        match c.funcion()?.padre.and_then(aparatos::funcion) {
            Some(p) => salida.texto(&alloc::format!("{}", p.direccion)),
            None => salida.nada(),
        }
        Ok(())
    })),
    // Secundario y subordinado; nada si no es un puente recorrido.
    hoja!("buses", calcular!(|c, salida| {
        match c.funcion()?.buses_puente() {
            Some((secundario, subordinado)) => salida.lista_naturales(&[u64::from(secundario), u64::from(subordinado)]),
            None => salida.nada(),
        }
        Ok(())
    })),
    // La línea del IOAPIC a la que llega su INTx; nada si no tiene.
    hoja!("linea", calcular!(|c, salida| {
        match &c.funcion()?.intx {
            Some(l) => salida.natural(u64::from(l.gsi)),
            None => salida.nada(),
        }
        Ok(())
    })),
    // Cuatro números por BAR: tipo (`tipo_bar`), dirección, bytes y si es precargable.
    hoja!("bars", calcular!(|c, salida| {
        let bars = c.funcion()?.bars_sin_esperar().ok_or(Error::DebeEsperar)?;
        salida.lista(bars.len() * 4);
        for b in &bars {
            salida.natural(tipo_bar(b.tipo));
            salida.natural(b.direccion);
            salida.natural(b.tamano);
            salida.natural(u64::from(b.precargable));
        }
        Ok(())
    })),
    // Los 64 bytes de su cabecera, en palabras de 32 bits, leídos al momento.
    hoja!("cabecera", calcular!(|c, salida| {
        let f = c.funcion()?;
        salida.lista(16);
        for registro in (0..64u16).step_by(4) {
            salida.natural(u64::from(f.leer32(registro)));
        }
        Ok(())
    })),
    hoja!("grupo", natural!(|c| u64::from(c.funcion()?.grupo))),
    hoja!("es_puente", booleano!(|c| c.funcion()?.es_puente())),
    hoja!("del_sistema", booleano!(|c| c.funcion()?.del_sistema)),
    hoja!("vectores_msi", natural!(|c| {
        let f = c.funcion()?;
        if f.caps.msi.is_some() { u64::from(f.caps.msi_vectores) } else { 0 }
    })),
    hoja!("vectores_msix", natural!(|c| {
        let f = c.funcion()?;
        if f.caps.msix.is_some() { u64::from(f.caps.msix_vectores) } else { 0 }
    })),
    hoja!("entregado", booleano!(|c| c.funcion()?.entrega_sin_esperar().ok_or(Error::DebeEsperar)?.0)),
    hoja!("retirado", booleano!(|c| c.funcion()?.entrega_sin_esperar().ok_or(Error::DebeEsperar)?.1)),
    hoja!("interrupciones", natural!(|c| c.funcion()?.interrupciones_disparadas())),
    hoja!("fallos_dma", natural!(|c| c.funcion()?.fallos_dma_contados())),
]);
