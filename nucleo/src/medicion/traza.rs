//! Trazas del núcleo: un anillo de eventos por CPU.
//!
//! Cada CPU tiene un anillo de `EVENTOS_POR_CPU` eventos de 32 bytes que solo
//! ella escribe (también desde interrupciones: cada escritor reserva su lugar
//! con un `fetch_add` y los demás lo ven completo recién cuando termina). Un
//! evento es cuatro palabras atómicas: secuencia, TSC, metadatos y dato. La
//! secuencia se escribe al final con `Release` y se lee con `Acquire` antes y
//! después de copiar el evento, así un lector que alcanzó a la escritora (anillo
//! que dio la vuelta) descarta el evento a medias en vez de mostrarlo roto.
//!
//! Hay categorías que se encienden y apagan juntas con una máscara global. Con
//! la categoría apagada registrar un evento cuesta una lectura atómica relajada
//! y una comparación; el anillo no se toca. La máscara inicial viene de la
//! opción `traza=N` del arranque (N = máscara de categorías) y los programas la
//! cambian con la llamada `TrazaControlar`.
//!
//! Los anillos están al final de la región que sobrevive a un reinicio en caliente
//! (`comun::medicion::caja`): si la máquina se para entera, el arranque siguiente los
//! copia y se los entrega a `inicio`. Los eventos se escriben sin pasar por la caché, que
//! se pierde en el reinicio. Las CPU que no caben, o todas si no hay región, usan memoria
//! normal puesta a cero que no se libera nunca; si no la hay, esa CPU no traza.

use alloc::alloc::{Layout, alloc_zeroed};
use alloc::vec::Vec;
use core::arch::asm;
use core::fmt::{self, Write};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use comun::arranque::InfoArranque;
use comun::llamadas::Error;
use comun::medicion::caja;

use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros;
use crate::memoria::{DirFisica, fisica_a_virtual};
use crate::reloj;
use crate::sinc::Candado;

/// Eventos de cada anillo (potencia de 2).
pub const EVENTOS_POR_CPU: usize = caja::EVENTOS;
/// Bytes de un evento al leerlo desde un programa.
pub const BYTES_EVENTO: usize = caja::BYTES_EVENTO;

/// Categorías de eventos: un bit cada una en la máscara.
pub mod categoria {
    pub const PLANIFICADOR: u64 = 1 << 0;
    pub const INTERRUPCIONES: u64 = 1 << 1;
    pub const LLAMADAS: u64 = 1 << 2;
    pub const FALLOS_PAGINA: u64 = 1 << 3;
    pub const IPIS: u64 = 1 << 4;
    pub const TLB: u64 = 1 << 5;
    pub const MEMORIA: u64 = 1 << 6;
    pub const CANDADOS: u64 = 1 << 7;
    pub const ENERGIA: u64 = 1 << 8;
    /// Todas las categorías definidas.
    pub const TODAS: u64 = (1 << 9) - 1;
    /// Las que se encienden mientras se mide: dicen dónde se paró una CPU. Sin la
    /// memoria, que es la más frecuente y la que menos dice.
    pub const AL_MEDIR: u64 = TODAS & !MEMORIA;
}

/// Tipos de evento por categoría (el campo `tipo` de los metadatos).
pub mod tipo {
    /// Planificador: cambio de hilo; dato = identificador del hilo que entra.
    pub const CAMBIO_DE_HILO: u8 = 1;
    /// Planificador: despertar; dato = identificador del hilo despertado.
    pub const DESPERTAR: u8 = 2;
    /// Interrupciones: entrada; dato = vector.
    pub const INTERRUPCION: u8 = 1;
    /// Interrupciones: lo que corría al tomar una muestra; dato = su dirección.
    pub const MUESTRA: u8 = 2;
    /// Llamadas: entrada; dato = número de llamada.
    pub const LLAMADA: u8 = 1;
    /// Fallos de página: dato = dirección; extra = código de error.
    pub const FALLO_DE_PAGINA: u8 = 1;
    /// IPI enviada; dato = vector; extra = CPU de destino.
    pub const IPI_ENVIADA: u8 = 1;
    /// IPI recibida; dato = vector.
    pub const IPI_RECIBIDA: u8 = 2;
    /// TLB: vaciado; dato = dirección o 0 si fue total; extra = páginas.
    pub const VACIADO_TLB: u8 = 1;
    /// Memoria: reserva de páginas; dato = páginas; extra = orden.
    pub const RESERVA_PAGINAS: u8 = 1;
    /// Memoria: liberación de páginas; dato = páginas.
    pub const LIBERACION_PAGINAS: u8 = 2;
    /// Candados: espera larga; dato = dirección del candado.
    pub const ESPERA_DE_CANDADO: u8 = 1;
    /// Energía: cambio de estado; dato = estado nuevo.
    pub const CAMBIO_DE_ESTADO: u8 = 1;
}

/// Nombre de una categoría (la de un solo bit).
pub fn nombre_categoria(indice: u8) -> &'static str {
    match indice {
        0 => "planificador",
        1 => "interrupciones",
        2 => "llamadas",
        3 => "fallos de página",
        4 => "IPI",
        5 => "TLB",
        6 => "memoria",
        7 => "candados",
        8 => "energía",
        _ => "?",
    }
}

/// Un evento: cuatro palabras atómicas (32 bytes).
#[repr(C)]
struct Evento {
    /// Secuencia del evento + 1; 0 mientras se escribe o si nunca se escribió.
    secuencia: AtomicU64,
    tsc: AtomicU64,
    /// Bits 0..8 categoría (índice del bit), 8..16 tipo, 16..32 CPU, 32..64 dato extra.
    meta: AtomicU64,
    dato: AtomicU64,
}

const _: () = assert!(size_of::<Evento>() == BYTES_EVENTO);

struct Anillo {
    base: AtomicPtr<Evento>,
    /// Secuencia del próximo evento que se escribe.
    cabeza: AtomicU64,
    /// Secuencia del próximo evento que `leer` entrega.
    cursor: AtomicU64,
    /// Un lector a la vez en `leer`.
    leyendo: AtomicBool,
    /// Está en la región que sobrevive: se escribe sin caché.
    sobrevive: AtomicBool,
}

impl Anillo {
    const NUEVO: Anillo = Anillo {
        base: AtomicPtr::new(null_mut()),
        cabeza: AtomicU64::new(0),
        cursor: AtomicU64::new(0),
        leyendo: AtomicBool::new(false),
        sobrevive: AtomicBool::new(false),
    };

    fn evento(&self, secuencia: u64) -> Option<&Evento> {
        let base = self.base.load(Ordering::Acquire);
        if base.is_null() {
            return None;
        }
        let indice = (secuencia % EVENTOS_POR_CPU as u64) as usize;
        // SEGURIDAD: `base` apunta a `EVENTOS_POR_CPU` eventos puestos a cero que
        // nunca se liberan (los pone `iniciar_cpu`); `indice` es menor que esa
        // cantidad; un `Evento` de ceros es válido (solo atómicos).
        Some(unsafe { &*base.add(indice) })
    }
}

static ANILLOS: PorCpu<Anillo> = PorCpu([const { Anillo::NUEVO }; MAX_CPUS]);

/// Categorías encendidas.
static MASCARA: AtomicU64 = AtomicU64::new(0);

/// Dirección virtual de la caja (0 = no hay).
static CAJA: AtomicU64 = AtomicU64::new(0);
/// La del arranque anterior, si se quedó sin cerrar.
static PREVIA: Candado<Option<Vec<u8>>> = Candado::new(None);

/// Escribe una palabra en memoria sin dejarla en la caché.
#[inline(always)]
fn escribir_directo(palabra: &AtomicU64, valor: u64) {
    // SEGURIDAD: es una palabra alineada de un anillo o de la cabecera de la caja, que
    // solo se leen y escriben enteras.
    unsafe { asm!("movnti [{}], {}", in(reg) palabra.as_ptr(), in(reg) valor, options(nostack, preserves_flags)) };
}

/// Que lo escrito con `escribir_directo` salga ya hacia la memoria.
#[inline(always)]
fn asentar() {
    // SEGURIDAD: solo ordena las escrituras anteriores.
    unsafe { asm!("sfence", options(nostack, preserves_flags)) };
}

fn palabra_de_caja(n: usize) -> Option<&'static AtomicU64> {
    let base = CAJA.load(Ordering::Acquire);
    // SEGURIDAD: la caja está en la región persistente, en el mapa directo y para
    // siempre; `n` es de la cabecera, que mide 4096 bytes.
    (base != 0 && n < caja::CABECERA / 8).then(|| unsafe { &*(base as *const AtomicU64).add(n) })
}

/// Rescata la caja del arranque anterior y empieza una nueva.
fn iniciar_caja(info: &InfoArranque) {
    let Some(desde) = crate::fallos::volcado::fin_de_region(info) else { return };
    let base = fisica_a_virtual(DirFisica(desde)) as u64;
    CAJA.store(base, Ordering::Release);
    let palabra = |n: usize| palabra_de_caja(n).map_or(0, |p| p.load(Ordering::Relaxed));
    if palabra(0) == caja::FIRMA && palabra(caja::EN_VERSION) == caja::VERSION {
        let mut copia = Vec::new();
        if copia.try_reserve_exact(caja::BYTES).is_ok() {
            // SEGURIDAD: la caja mide `caja::BYTES` y todavía nadie escribe en ella.
            copia.extend_from_slice(unsafe { core::slice::from_raw_parts(base as *const u8, caja::BYTES) });
            *PREVIA.lock() = Some(copia);
        }
        crate::aviso!("medicion: el arranque anterior no terminó apagando ni reiniciando; queda lo último que hizo cada CPU");
    }
    // Los eventos viejos no se pueden confundir con los nuevos.
    for n in 0..caja::BYTES / 8 {
        // SEGURIDAD: dentro de la caja, alineada; nadie más la usa todavía.
        escribir_directo(unsafe { &*(base as *const AtomicU64).add(n) }, 0);
    }
    let (tsc, ns) = (registros::leer_tsc(), reloj::monotonico());
    let cabecera = [
        (caja::EN_VERSION, caja::VERSION),
        (caja::EN_EVENTOS, EVENTOS_POR_CPU as u64),
        (caja::EN_FRECUENCIA, reloj::frecuencia_tsc()),
        (caja::EN_NUCLEO, info.nucleo_virtual),
        (caja::EN_TSC, tsc),
        (caja::EN_NS, ns as u64),
        (0, caja::FIRMA),
    ];
    for (n, valor) in cabecera {
        if let Some(p) = palabra_de_caja(n) {
            escribir_directo(p, valor);
        }
    }
    asentar();
}

/// Lo del arranque anterior, una sola vez.
pub fn tomar_previa() -> Option<Vec<u8>> {
    PREVIA.lock().take()
}

/// La máquina se apaga o se reinicia como debe: no hay nada que rescatar.
pub fn cerrar_caja() {
    if let Some(p) = palabra_de_caja(0) {
        escribir_directo(p, 0);
        asentar();
    }
}

/// Las categorías de `AL_MEDIR`, además de las que se pidieron en el arranque.
pub fn al_medir(si: bool) {
    let pedidas = crate::opciones::opcion_numero("traza").unwrap_or(0) & categoria::TODAS;
    MASCARA.store(if si { pedidas | categoria::AL_MEDIR } else { pedidas }, Ordering::Relaxed);
}

/// Lee la opción `traza=N` del arranque y prepara la caja.
pub fn iniciar(info: &InfoArranque) {
    iniciar_caja(info);
    if let Some(valor) = crate::opciones::opcion_numero("traza") {
        MASCARA.store(valor & categoria::TODAS, Ordering::Relaxed);
    }
}

/// Reserva el anillo de la CPU que ejecuta. Si no hay memoria esa CPU no traza.
pub fn iniciar_cpu() {
    let anillo = ANILLOS.actual();
    if !anillo.base.load(Ordering::Acquire).is_null() {
        return;
    }
    let (cpu, en_caja) = (percpu::indice(), CAJA.load(Ordering::Acquire));
    if en_caja != 0 && cpu < caja::CPUS {
        anillo.sobrevive.store(true, Ordering::Relaxed);
        anillo.base.store((en_caja as usize + caja::CABECERA + cpu * caja::POR_CPU) as *mut Evento, Ordering::Release);
        return;
    }
    let Ok(disposicion) = Layout::array::<Evento>(EVENTOS_POR_CPU) else {
        return;
    };
    // SEGURIDAD: `disposicion` no es de tamaño cero; la memoria devuelta (o nula
    // si no hay) se usa solo como `Evento`, para el que los ceros son un valor válido.
    let memoria = unsafe { alloc_zeroed(disposicion) }.cast::<Evento>();
    if memoria.is_null() {
        crate::aviso!("medicion: sin memoria para el anillo de trazas de la CPU {}", percpu::indice());
        return;
    }
    anillo.base.store(memoria, Ordering::Release);
}

/// Categorías encendidas ahora.
pub fn activas() -> u64 {
    MASCARA.load(Ordering::Relaxed)
}

/// Lo que se sabe del anillo de trazas de una CPU, sin tocar sus eventos.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadisticasAnillo {
    /// La CPU tiene anillo (si no hubo memoria al armarlo, no traza).
    pub con_anillo: bool,
    /// Eventos escritos desde el arranque.
    pub escritos: u64,
    /// Eventos que `leer` ya entregó (o saltó por haber sido pisados).
    pub leidos: u64,
    /// Eventos pisados antes de que `leer` los entregara.
    pub pisados: u64,
}

/// Estadísticas del anillo de la CPU `cpu`, o `None` si no existe. Solo lee
/// contadores atómicos: no toma candados ni reserva memoria.
pub fn estadisticas_anillo(cpu: usize) -> Option<EstadisticasAnillo> {
    let anillo = ANILLOS.de(cpu)?;
    let escritos = anillo.cabeza.load(Ordering::Acquire);
    let cursor = anillo.cursor.load(Ordering::Relaxed);
    Some(EstadisticasAnillo {
        con_anillo: !anillo.base.load(Ordering::Acquire).is_null(),
        escritos,
        leidos: cursor,
        pisados: escritos.saturating_sub(EVENTOS_POR_CPU as u64).saturating_sub(cursor),
    })
}

/// Enciende exactamente las categorías de `mascara`.
pub fn controlar(mascara: u64) -> Result<(), Error> {
    if mascara & !categoria::TODAS != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    MASCARA.store(mascara, Ordering::Relaxed);
    Ok(())
}

/// Anota un evento de la categoría `categoria` (un solo bit de `categoria::*`)
/// si está encendida. Con la categoría apagada solo lee la máscara.
#[inline(always)]
pub fn registrar(categoria: u64, tipo: u8, dato: u64, extra: u32) {
    if MASCARA.load(Ordering::Relaxed) & categoria == 0 {
        return;
    }
    registrar_encendido(categoria, tipo, dato, extra);
}

#[inline(never)]
fn registrar_encendido(categoria: u64, tipo: u8, dato: u64, extra: u32) {
    if percpu::id_para_candado() == u32::MAX {
        return;
    }
    let cpu = percpu::indice();
    let anillo = &ANILLOS.0[cpu];
    let secuencia = anillo.cabeza.fetch_add(1, Ordering::AcqRel);
    let Some(evento) = anillo.evento(secuencia) else {
        return;
    };
    let indice_categoria = categoria.trailing_zeros() as u64;
    let meta = indice_categoria | (u64::from(tipo) << 8) | ((cpu as u64 & 0xFFFF) << 16) | (u64::from(extra) << 32);
    if anillo.sobrevive.load(Ordering::Relaxed) {
        escribir_directo(&evento.secuencia, 0);
        escribir_directo(&evento.tsc, registros::leer_tsc_sin_orden());
        escribir_directo(&evento.meta, meta);
        escribir_directo(&evento.dato, dato);
        asentar();
        escribir_directo(&evento.secuencia, secuencia + 1);
        asentar();
        return;
    }
    evento.secuencia.store(0, Ordering::Release);
    evento.tsc.store(registros::leer_tsc_sin_orden(), Ordering::Relaxed);
    evento.meta.store(meta, Ordering::Relaxed);
    evento.dato.store(dato, Ordering::Relaxed);
    evento.secuencia.store(secuencia + 1, Ordering::Release);
}

/// Copia el evento de `secuencia` si sigue entero.
fn copiar(anillo: &Anillo, secuencia: u64) -> Option<(u64, u64, u64)> {
    let evento = anillo.evento(secuencia)?;
    let antes = evento.secuencia.load(Ordering::Acquire);
    if antes != secuencia + 1 {
        return None;
    }
    let tsc = evento.tsc.load(Ordering::Relaxed);
    let meta = evento.meta.load(Ordering::Relaxed);
    let dato = evento.dato.load(Ordering::Relaxed);
    (evento.secuencia.load(Ordering::Acquire) == antes).then_some((tsc, meta, dato))
}

/// Escribe en `w` los últimos `n` eventos de la CPU `cpu`, del más viejo al más
/// nuevo. No toma candados ni reserva memoria: sirve dentro de la pantalla de fallo.
pub fn volcar_cpu(cpu: usize, n: usize, w: &mut dyn Write) -> fmt::Result {
    let Some(anillo) = ANILLOS.de(cpu) else {
        return Ok(());
    };
    let cabeza = anillo.cabeza.load(Ordering::Acquire);
    if anillo.base.load(Ordering::Acquire).is_null() {
        return writeln!(w, "  (esta CPU no tiene anillo de trazas)");
    }
    if cabeza == 0 {
        return writeln!(w, "  (sin eventos: las categorías de traza están apagadas; máscara {:#x})", activas());
    }
    let desde = cabeza.saturating_sub(n.min(EVENTOS_POR_CPU) as u64);
    for secuencia in desde..cabeza {
        let Some((tsc, meta, dato)) = copiar(anillo, secuencia) else {
            continue;
        };
        let ns = reloj::instante_de_tsc(tsc).max(0) as u64;
        writeln!(
            w,
            "  [{}.{:06}] {} tipo {} dato {:#x} extra {:#x}",
            ns / 1_000_000_000,
            (ns / 1000) % 1_000_000,
            nombre_categoria((meta & 0xFF) as u8),
            (meta >> 8) & 0xFF,
            dato,
            meta >> 32
        )?;
    }
    Ok(())
}

/// Copia a `destino` eventos de la CPU `cpu` desde el cursor de lectura (de a
/// `BYTES_EVENTO` bytes: secuencia, TSC, metadatos, dato; cada uno `u64` en
/// orden de la máquina) y avanza el cursor. Si la escritora dio la vuelta y
/// pisó eventos sin leer, el cursor salta al más viejo que queda. Devuelve los
/// bytes escritos.
pub fn leer(cpu: usize, destino: &mut [u8]) -> Result<usize, Error> {
    let anillo = ANILLOS.de(cpu).ok_or(Error::ArgumentoInvalido)?;
    if anillo.base.load(Ordering::Acquire).is_null() {
        return Ok(0);
    }
    if anillo.leyendo.swap(true, Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    let cabeza = anillo.cabeza.load(Ordering::Acquire);
    let mut cursor = anillo.cursor.load(Ordering::Relaxed).max(cabeza.saturating_sub(EVENTOS_POR_CPU as u64));
    let mut escritos = 0usize;
    while cursor < cabeza && escritos + BYTES_EVENTO <= destino.len() {
        if let Some((tsc, meta, dato)) = copiar(anillo, cursor) {
            let trozo = &mut destino[escritos..escritos + BYTES_EVENTO];
            trozo[0..8].copy_from_slice(&cursor.to_ne_bytes());
            trozo[8..16].copy_from_slice(&tsc.to_ne_bytes());
            trozo[16..24].copy_from_slice(&meta.to_ne_bytes());
            trozo[24..32].copy_from_slice(&dato.to_ne_bytes());
            escritos += BYTES_EVENTO;
        }
        cursor += 1;
    }
    anillo.cursor.store(cursor, Ordering::Relaxed);
    anillo.leyendo.store(false, Ordering::Release);
    Ok(escritos)
}
