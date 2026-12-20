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
//! Los anillos se reservan una sola vez por CPU (`iniciar_cpu`) con memoria
//! puesta a cero y no se liberan nunca. Si no hay memoria para uno, esa CPU
//! simplemente no traza.

use alloc::alloc::{Layout, alloc_zeroed};
use core::fmt::{self, Write};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use comun::llamadas::Error;

use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros;
use crate::reloj;

/// Eventos de cada anillo (potencia de 2).
pub const EVENTOS_POR_CPU: usize = 2048;
/// Bytes de un evento al leerlo desde un programa.
pub const BYTES_EVENTO: usize = 32;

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
}

/// Tipos de evento por categoría (el campo `tipo` de los metadatos).
pub mod tipo {
    /// Planificador: cambio de hilo; dato = identificador del hilo que entra.
    pub const CAMBIO_DE_HILO: u8 = 1;
    /// Planificador: despertar; dato = identificador del hilo despertado.
    pub const DESPERTAR: u8 = 2;
    /// Interrupciones: entrada; dato = vector.
    pub const INTERRUPCION: u8 = 1;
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
}

impl Anillo {
    const NUEVO: Anillo = Anillo {
        base: AtomicPtr::new(null_mut()),
        cabeza: AtomicU64::new(0),
        cursor: AtomicU64::new(0),
        leyendo: AtomicBool::new(false),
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

/// Lee la opción `traza=N` del arranque y reserva el anillo de esta CPU.
pub fn iniciar() {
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
