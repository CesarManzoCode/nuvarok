//! Registro de eventos de seguridad y protecciones del núcleo.
//!
//! - **Anillo de eventos:** `CAPACIDAD` eventos (`EventoSeguridad`) en memoria
//!   estática, sin candados: cada evento toma su número con `fetch_add` y su
//!   ranura lleva un sello que dice qué evento tiene y si está completo, así
//!   que se puede registrar desde cualquier contexto (manejadores de
//!   excepción, fallos de página, la pantalla de fallos) y leer en paralelo.
//!   Registran: #CP (pila sombra), SMEP, SMAP y NX (`memoria::fallo`), W^X
//!   (`memoria`), `SinDerechos` y los cambios con recursos privilegiados
//!   (`llamadas::despacho`), los procesos terminados por un fallo
//!   (`fallos::programa`) y los canarios rotos (`canario`).
//! - **Lectura:** `SeguridadLeer` con el recurso de seguridad.
//! - **Avisos:** cada suscripción (`SeguridadSuscribir`, como mucho
//!   `MAX_SUSCRIPCIONES`) recibe un paquete `paquete::SEGURIDAD` por evento.
//!   Los paquetes los manda el hilo del núcleo «seguridad», nunca quien
//!   registra (que puede estar en una interrupción o con candados tomados):
//!   se lo despierta solo si quien registra tiene las interrupciones
//!   encendidas (entonces no tiene ningún `Candado`) y, si no, el hilo mira
//!   el anillo cada `PERIODO_NS`.
//! - **Canarios** (`canario`) y **pruebas** de `SeguridadProbar` (`pruebas`).
//!
//! La pieza solo anota y reparte avisos: qué hacer con un evento lo decide
//! el programa que lo lee (D-021).

pub mod canario;
pub mod pruebas;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::{
    Error, EventoSeguridad, InfoSeguridad, Paquete, evento_seguridad, info_seguridad, paquete,
};

use crate::cpu::{percpu, registros};
use crate::objetos::Puerto;
use crate::sinc::Candado;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Eventos que guarda el anillo (potencia de dos).
pub const CAPACIDAD: usize = 1024;
/// Suscripciones como mucho.
pub const MAX_SUSCRIPCIONES: usize = 64;
/// Cada cuánto mira el hilo «seguridad» si hay eventos sin avisar.
const PERIODO_NS: i64 = 250_000_000;

/// Una ranura del anillo. `sello` = secuencia + 1 cuando el evento está
/// completo; 0 mientras se escribe.
struct Ranura {
    sello: AtomicU64,
    instante: AtomicU64,
    tipo_cpu: AtomicU64,
    proceso: AtomicU64,
    hilo: AtomicU64,
    datos: [AtomicU64; 3],
}

impl Ranura {
    const VACIA: Ranura = Ranura {
        sello: AtomicU64::new(0),
        instante: AtomicU64::new(0),
        tipo_cpu: AtomicU64::new(0),
        proceso: AtomicU64::new(0),
        hilo: AtomicU64::new(0),
        datos: [const { AtomicU64::new(0) }; 3],
    };
}

static ANILLO: [Ranura; CAPACIDAD] = [const { Ranura::VACIA }; CAPACIDAD];
/// Secuencia del próximo evento.
static PROXIMO: AtomicU64 = AtomicU64::new(0);
/// Eventos por tipo.
static POR_TIPO: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
/// Pilas sombra del núcleo vivas.
static PILAS_SOMBRA_NUCLEO: AtomicU64 = AtomicU64::new(0);

struct Suscripcion {
    puerto: Arc<Puerto>,
    clave: u64,
}

static SUSCRIPCIONES: Candado<Vec<Suscripcion>> = Candado::new(Vec::new());
/// Secuencia del próximo evento que el hilo «seguridad» tiene que avisar.
static AVISADO: AtomicU64 = AtomicU64::new(0);
static TRABAJO: ColaEspera = ColaEspera::nueva();
static HILO_LISTO: AtomicBool = AtomicBool::new(false);

// --- Registrar -------------------------------------------------------------------------------

/// Proceso e hilo que corren en esta CPU (0 si ninguno o si la CPU no está lista).
fn actuales() -> (u64, u64) {
    if !percpu::gs_listo() {
        return (0, 0);
    }
    let crudo = crate::tareas::hilo_actual_crudo();
    if crudo.is_null() {
        return (0, 0);
    }
    // SEGURIDAD: el hilo actual vive mientras corre en esta CPU.
    let hilo = unsafe { &*crudo };
    let proceso = if hilo.es_del_nucleo() { 0 } else { hilo.proceso().id() };
    (proceso, hilo.id())
}

/// Anota un evento sin despertar a nadie. Devuelve su secuencia.
fn anotar(tipo: u32, proceso: u64, hilo: u64, datos: [u64; 3]) -> u64 {
    let secuencia = PROXIMO.fetch_add(1, Ordering::AcqRel);
    let r = &ANILLO[secuencia as usize % CAPACIDAD];
    r.sello.store(0, Ordering::Release);
    let cpu = if percpu::gs_listo() { percpu::indice() as u64 } else { 0 };
    let instante = crate::reloj::monotonico() as u64;
    r.instante.store(instante, Ordering::Relaxed);
    r.tipo_cpu.store(u64::from(tipo) | (cpu << 32), Ordering::Relaxed);
    r.proceso.store(proceso, Ordering::Relaxed);
    r.hilo.store(hilo, Ordering::Relaxed);
    for (celda, valor) in r.datos.iter().zip(datos) {
        celda.store(valor, Ordering::Relaxed);
    }
    r.sello.store(secuencia + 1, Ordering::Release);
    if let Some(cuenta) = POR_TIPO.get(tipo as usize) {
        cuenta.fetch_add(1, Ordering::Relaxed);
    }
    secuencia
}

/// Despierta al hilo «seguridad» si se puede hacer sin riesgo aquí.
fn avisar_si_se_puede() {
    if HILO_LISTO.load(Ordering::Acquire)
        && !crate::fallos::en_curso()
        && registros::leer_rflags() & registros::rflags::IF != 0
    {
        TRABAJO.despertar_todos();
    }
}

/// Registra un evento del proceso y el hilo actuales. Devuelve su secuencia.
pub fn registrar_violacion(tipo: u32, d0: u64, d1: u64, d2: u64) -> u64 {
    let (proceso, hilo) = actuales();
    let secuencia = anotar(tipo, proceso, hilo, [d0, d1, d2]);
    avisar_si_se_puede();
    secuencia
}

/// Registra un evento de `proceso` y `hilo`. Devuelve su secuencia.
pub fn registrar_para(tipo: u32, proceso: u64, hilo: u64, datos: [u64; 3]) -> u64 {
    let secuencia = anotar(tipo, proceso, hilo, datos);
    avisar_si_se_puede();
    secuencia
}

/// Registra un evento sin despertar a nadie (desde caminos que terminan en
/// la pantalla de fallos).
pub fn registrar_sin_avisar(tipo: u32, d0: u64, d1: u64, d2: u64) -> u64 {
    let (proceso, hilo) = actuales();
    anotar(tipo, proceso, hilo, [d0, d1, d2])
}

/// Se negó un mapeo o un cambio de permisos con escribir y ejecutar a la vez.
pub fn registrar_w_x(permisos: u64, direccion: u64, largo: u64) {
    registrar_violacion(evento_seguridad::W_X, permisos, direccion, largo);
}

/// Una llamada terminó en `SinDerechos` o cambió algo con un recurso privilegiado.
pub fn registrar_llamada(tipo: u32, numero: u64, a0: u64, a1: u64) {
    registrar_violacion(tipo, numero, a0, a1);
}

pub fn pila_sombra_nucleo_creada() {
    PILAS_SOMBRA_NUCLEO.fetch_add(1, Ordering::Relaxed);
}

pub fn pila_sombra_nucleo_soltada() {
    PILAS_SOMBRA_NUCLEO.fetch_sub(1, Ordering::Relaxed);
}

// --- Leer ------------------------------------------------------------------------------------

/// Lee el evento `secuencia` si sigue en el anillo y está completo.
fn leer_evento(secuencia: u64) -> Option<EventoSeguridad> {
    let r = &ANILLO[secuencia as usize % CAPACIDAD];
    if r.sello.load(Ordering::Acquire) != secuencia + 1 {
        return None;
    }
    let tipo_cpu = r.tipo_cpu.load(Ordering::Relaxed);
    let evento = EventoSeguridad {
        secuencia,
        instante_ns: r.instante.load(Ordering::Relaxed) as i64,
        tipo: tipo_cpu as u32,
        cpu: (tipo_cpu >> 32) as u32,
        proceso: r.proceso.load(Ordering::Relaxed),
        hilo: r.hilo.load(Ordering::Relaxed),
        datos: [r.datos[0].load(Ordering::Relaxed), r.datos[1].load(Ordering::Relaxed), r.datos[2].load(Ordering::Relaxed)],
    };
    // Si mientras se leía otro evento tomó la ranura, el sello cambió.
    (r.sello.load(Ordering::Acquire) == secuencia + 1).then_some(evento)
}

/// Copia a `destino` los eventos desde `desde` (o desde el más viejo que
/// queda, si `desde` ya salió del anillo). Devuelve (copiados, secuencia
/// siguiente a pedir).
pub fn leer(desde: u64, destino: &mut [EventoSeguridad]) -> (usize, u64) {
    let proximo = PROXIMO.load(Ordering::Acquire);
    let mas_viejo = proximo.saturating_sub(CAPACIDAD as u64);
    let mut secuencia = desde.max(mas_viejo);
    let mut copiados = 0;
    while secuencia < proximo && copiados < destino.len() {
        if let Some(evento) = leer_evento(secuencia) {
            destino[copiados] = evento;
            copiados += 1;
        }
        secuencia += 1;
    }
    (copiados, secuencia)
}

/// Llama a `f` con los últimos `cantidad` eventos completos, del más viejo al
/// más nuevo. Sin memoria dinámica ni candados (lo usa el volcado de fallos).
pub fn ultimos_eventos(cantidad: usize, mut f: impl FnMut(&EventoSeguridad)) {
    let proximo = PROXIMO.load(Ordering::Acquire);
    let desde = proximo.saturating_sub(cantidad.min(CAPACIDAD) as u64);
    for secuencia in desde..proximo {
        if let Some(evento) = leer_evento(secuencia) {
            f(&evento);
        }
    }
}

/// Estado de las protecciones del núcleo.
pub fn info() -> InfoSeguridad {
    use crate::cpu::pila_sombra;
    let mut banderas = 0u64;
    if pila_sombra::cpu_la_tiene() {
        banderas |= info_seguridad::CPU_PILA_SOMBRA;
    }
    if pila_sombra::nucleo_elegida() && pila_sombra::encendida_aqui() {
        banderas |= info_seguridad::PILA_SOMBRA_NUCLEO;
    }
    if pila_sombra::usuario_activa() {
        banderas |= info_seguridad::PILA_SOMBRA_USUARIO;
    }
    if pila_sombra::apagada_por_opcion() {
        banderas |= info_seguridad::PILA_SOMBRA_APAGADA;
    }
    if canario::protector_compilado() {
        banderas |= info_seguridad::PROTECTOR_PILA;
    }
    if canario::elegido() {
        banderas |= info_seguridad::CANARIO_ELEGIDO;
    }
    banderas |= info_seguridad::CANARIO_PIE_PILAS;
    if crate::fallos::volcado::capacidad() > 0 {
        banderas |= info_seguridad::VOLCADO_REGION;
    }
    if crate::fallos::volcado::tamano_previo() > 0 {
        banderas |= info_seguridad::VOLCADO_PREVIO;
    }
    match pruebas::fallo_permitido() {
        Some(pruebas::FalloPermitido::Canario) => banderas |= info_seguridad::PROBAR_FALLO_CANARIO,
        Some(pruebas::FalloPermitido::PilaSombra) => banderas |= info_seguridad::PROBAR_FALLO_PILA_SOMBRA,
        None => {}
    }
    let proximo = PROXIMO.load(Ordering::Acquire);
    let suscripciones = {
        let mut lista = SUSCRIPCIONES.lock();
        lista.retain(|s| !s.puerto.esta_cerrado());
        lista.len() as u32
    };
    InfoSeguridad {
        banderas,
        proximo_evento: proximo,
        eventos_descartados: proximo.saturating_sub(CAPACIDAD as u64),
        capacidad_anillo: CAPACIDAD as u32,
        suscripciones,
        comprobaciones_canario: canario::comprobaciones(),
        pilas_sombra_nucleo: PILAS_SOMBRA_NUCLEO.load(Ordering::Relaxed),
        pilas_sombra_usuario: pila_sombra::creadas_usuario(),
        volcado_capacidad: crate::fallos::volcado::capacidad(),
        volcado_previo: crate::fallos::volcado::tamano_previo(),
        por_tipo: core::array::from_fn(|i| POR_TIPO[i].load(Ordering::Relaxed)),
    }
}

// --- Suscripciones y el hilo «seguridad» ----------------------------------------------------------

/// Suscribe `puerto` a los eventos con `clave`. Devuelve la secuencia del
/// próximo evento: el primer paquete que reciba tendrá esa o una mayor.
pub fn suscribir(puerto: Arc<Puerto>, clave: u64) -> Result<u64, Error> {
    let mut lista = SUSCRIPCIONES.lock();
    lista.retain(|s| !s.puerto.esta_cerrado());
    if lista.len() >= MAX_SUSCRIPCIONES {
        return Err(Error::SinRecursos);
    }
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    lista.push(Suscripcion { puerto, clave });
    Ok(PROXIMO.load(Ordering::Acquire))
}

/// Arranca el hilo «seguridad», que manda los paquetes a los suscriptores.
pub fn iniciar() -> Result<(), Error> {
    AVISADO.store(PROXIMO.load(Ordering::Acquire), Ordering::Release);
    crate::tareas::hilo_del_nucleo("seguridad", hilo_seguridad, 0)?;
    HILO_LISTO.store(true, Ordering::Release);
    let i = info();
    crate::info!(
        "seguridad: anillo de {} eventos ({} registrados en el arranque); pila sombra del núcleo {}, de usuario {}; protector de pila {}; canario al pie de {} pilas del núcleo con pila sombra; volcado de fallos {}",
        CAPACIDAD,
        i.proximo_evento,
        if crate::cpu::pila_sombra::nucleo_elegida() { "sí" } else { "no" },
        if i.banderas & info_seguridad::PILA_SOMBRA_USUARIO != 0 { "sí" } else { "no" },
        if i.banderas & info_seguridad::PROTECTOR_PILA != 0 { "sí (canario elegido al azar)" } else { "no" },
        i.pilas_sombra_nucleo,
        if i.volcado_capacidad > 0 { "sí" } else { "no" }
    );
    Ok(())
}

fn hilo_seguridad(_dato: usize) {
    loop {
        let plazo = crate::reloj::monotonico().saturating_add(PERIODO_NS);
        let _ = TRABAJO.esperar_mientras(
            || AVISADO.load(Ordering::Acquire) >= PROXIMO.load(Ordering::Acquire),
            plazo,
            Interrumpible::No,
        );
        repartir();
    }
}

/// Manda un paquete por cada evento nuevo a cada suscripción.
fn repartir() {
    let proximo = PROXIMO.load(Ordering::Acquire);
    let mut secuencia = AVISADO.load(Ordering::Acquire).max(proximo.saturating_sub(CAPACIDAD as u64));
    while secuencia < proximo {
        if let Some(e) = leer_evento(secuencia) {
            let datos = [u64::from(e.tipo) | (u64::from(e.cpu) << 32), e.secuencia, e.proceso, e.datos[0]];
            let mut lista = SUSCRIPCIONES.lock();
            lista.retain(|s| {
                match s.puerto.encolar_usuario(Paquete { clave: s.clave, tipo: paquete::SEGURIDAD, estado: 0, datos }) {
                    Ok(()) => true,
                    Err(Error::EstadoIncorrecto) => false,
                    // Sin lugar: el suscriptor ve el salto de secuencia y lee el anillo.
                    Err(_) => true,
                }
            });
        }
        secuencia += 1;
    }
    AVISADO.store(proximo, Ordering::Release);
}
