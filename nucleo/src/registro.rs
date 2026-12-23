//! Registro del núcleo.
//!
//! Anillo de mensajes en memoria con niveles y marcas de tiempo, que sobrevive
//! a un reinicio en caliente: vive en la región física de registro persistente
//! que reserva el cargador (`InfoArranque.registro_previo`). Cada mensaje va
//! también a la consola (pantalla y puerto serie).
//!
//! # Disposición de la región
//!
//! ```text
//! 0      cabecera A (64 bytes)
//! 64     cabecera B (64 bytes)
//! 128    anillo de datos (capacidad = tamaño - 128)
//! ```
//!
//! Las dos cabeceras se escriben por turnos (la de mayor `generacion` válida
//! manda), así una escritura cortada por un reinicio nunca deja el registro
//! sin cabecera válida. Cada cabecera (todo little endian):
//!
//! | Desplazamiento | Tipo | Campo |
//! |---|---|---|
//! | 0 | u64 | firma `NVKREG01` |
//! | 8 | u32 | versión (1) |
//! | 12 | u32 | capacidad del anillo de datos |
//! | 16 | u64 | `inicio`: contador de bytes de la entrada más vieja |
//! | 24 | u64 | `fin`: contador de bytes tras la entrada más nueva |
//! | 32 | u64 | secuencia de la próxima entrada |
//! | 40 | u64 | generación de la cabecera |
//! | 48 | u64 | reservado (0) |
//! | 56 | u64 | suma de verificación de los bytes 0..56 |
//!
//! `inicio` y `fin` son contadores que solo crecen; la posición en el anillo
//! es el contador módulo la capacidad.
//!
//! # Formato de una entrada (el que leen los programas)
//!
//! | Desplazamiento | Tipo | Campo |
//! |---|---|---|
//! | 0 | u64 | secuencia (consecutiva, empieza en 0 en cada arranque) |
//! | 8 | i64 | instante monotónico en nanosegundos |
//! | 16 | u16 | índice de CPU |
//! | 18 | u8 | nivel: 0 Error, 1 Aviso, 2 Info, 3 Depurar |
//! | 19 | u8 | reservado (0) |
//! | 20 | u32 | largo del texto en bytes (0..=512) |
//! | 24 | — | texto UTF-8, sin terminador |
//!
//! Tamaño de la entrada: `24 + largo`; una entrada va pegada a la siguiente.

use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use comun::arranque::InfoArranque;

use crate::sinc::Candado;
use crate::{consola, opciones};

/// Tamaño de la cabecera de una entrada.
pub const CABECERA_ENTRADA: usize = 24;
/// Largo máximo del texto de una entrada.
pub const LARGO_MAXIMO_TEXTO: usize = 512;
/// Tamaño máximo de una entrada. Un búfer de lectura de este tamaño siempre
/// alcanza para avanzar.
pub const TAMANO_MAXIMO_ENTRADA: usize = CABECERA_ENTRADA + LARGO_MAXIMO_TEXTO;

const FIRMA: u64 = u64::from_le_bytes(*b"NVKREG01");
const VERSION: u32 = 1;
const TAMANO_CABECERA: usize = 64;
const DESPLAZAMIENTO_DATOS: usize = 2 * TAMANO_CABECERA;
/// Tamaño de la región persistente que usa el registro (y del búfer del registro previo).
const TAMANO_REGION: usize = 1 << 20;
/// Tamaño del anillo de respaldo si el cargador no dejó región persistente.
const TAMANO_RESPALDO: usize = 256 << 10;
/// Tamaño mínimo de una región para servir de anillo.
const TAMANO_MINIMO_REGION: usize = 4096;
const LINEA_CACHE: usize = 64;

/// Importancia de un mensaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Nivel {
    Error = 0,
    Aviso = 1,
    Info = 2,
    Depurar = 3,
}

impl Nivel {
    fn desde_u8(valor: u8) -> Option<Nivel> {
        match valor {
            0 => Some(Nivel::Error),
            1 => Some(Nivel::Aviso),
            2 => Some(Nivel::Info),
            3 => Some(Nivel::Depurar),
            _ => None,
        }
    }

    fn nombre(self) -> &'static str {
        match self {
            Nivel::Error => "ERROR",
            Nivel::Aviso => "AVISO",
            Nivel::Info => "INFO",
            Nivel::Depurar => "DEPURAR",
        }
    }
}

// ---------------------------------------------------------------------------
// Memoria estática
// ---------------------------------------------------------------------------

struct Bytes<const N: usize>(UnsafeCell<[u8; N]>);

// SEGURIDAD: los bytes solo se tocan por los caminos de este archivo: el anillo
// de respaldo bajo el candado `ANILLO`, y el búfer previo una sola vez en
// `iniciar` antes de publicarse como solo lectura.
unsafe impl<const N: usize> Sync for Bytes<N> {}

impl<const N: usize> Bytes<N> {
    const fn nuevo() -> Self {
        Bytes(UnsafeCell::new([0; N]))
    }

    fn puntero(&self) -> *mut u8 {
        self.0.get().cast::<u8>()
    }
}

static RESPALDO: Bytes<TAMANO_RESPALDO> = Bytes::nuevo();
static PREVIO: Bytes<TAMANO_REGION> = Bytes::nuevo();
static PREVIO_LARGO: AtomicUsize = AtomicUsize::new(0);
static PREVIO_LISTO: AtomicBool = AtomicBool::new(false);

static DEPURAR_EN_CONSOLA: AtomicBool = AtomicBool::new(false);
/// Los mensajes informativos también salen a la consola: durante el arranque, y
/// siempre con `pruebas` o `depurar`.
static INFORMAR_EN_CONSOLA: AtomicBool = AtomicBool::new(true);
static CPU_LISTA: AtomicBool = AtomicBool::new(false);

// Copias del estado del anillo para leerlas sin tomar `ANILLO` (las escribe
// quien tiene el candado, al terminar cada cambio). Las lee `estadisticas`.
static TOTAL_ENTRADAS: AtomicU64 = AtomicU64::new(0);
static TOTAL_PERDIDAS: AtomicU64 = AtomicU64::new(0);
static BYTES_USADOS: AtomicU64 = AtomicU64::new(0);
static CAPACIDAD_ANILLO: AtomicU64 = AtomicU64::new(0);
static PERSISTENTE: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Funciones auxiliares
// ---------------------------------------------------------------------------

/// Suma de verificación (FNV-1a de 64 bits con un pliegue final).
fn suma(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^ (h >> 29)
}

fn leer_u16(bytes: &[u8], desde: usize) -> u16 {
    u16::from_le_bytes([bytes[desde], bytes[desde + 1]])
}

fn leer_u32(bytes: &[u8], desde: usize) -> u32 {
    u32::from_le_bytes([bytes[desde], bytes[desde + 1], bytes[desde + 2], bytes[desde + 3]])
}

fn leer_u64(bytes: &[u8], desde: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&bytes[desde..desde + 8]);
    u64::from_le_bytes(b)
}

/// Vacía de las cachés `largo` bytes desde `inicio`, para que lleguen a la RAM
/// y sobrevivan a un reinicio en caliente.
fn vaciar_cache(inicio: *const u8, largo: usize) {
    if largo == 0 {
        return;
    }
    let primero = (inicio as usize) & !(LINEA_CACHE - 1);
    let ultimo = (inicio as usize).wrapping_add(largo - 1) & !(LINEA_CACHE - 1);
    let mut linea = primero;
    loop {
        // SEGURIDAD: `clflush` sobre una dirección de la región del registro,
        // que está mapeada; no modifica datos, solo los fuerza a memoria.
        unsafe { asm!("clflush [{0}]", in(reg) linea, options(nostack, preserves_flags)) };
        if linea >= ultimo {
            break;
        }
        linea += LINEA_CACHE;
    }
    // SEGURIDAD: `mfence` solo ordena accesos a memoria.
    unsafe { asm!("mfence", options(nostack, preserves_flags)) };
}

// ---------------------------------------------------------------------------
// Cabecera
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Cabecera {
    capacidad: u32,
    inicio: u64,
    fin: u64,
    secuencia: u64,
    generacion: u64,
}

impl Cabecera {
    fn codificar(&self) -> [u8; TAMANO_CABECERA] {
        let mut b = [0u8; TAMANO_CABECERA];
        b[0..8].copy_from_slice(&FIRMA.to_le_bytes());
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[12..16].copy_from_slice(&self.capacidad.to_le_bytes());
        b[16..24].copy_from_slice(&self.inicio.to_le_bytes());
        b[24..32].copy_from_slice(&self.fin.to_le_bytes());
        b[32..40].copy_from_slice(&self.secuencia.to_le_bytes());
        b[40..48].copy_from_slice(&self.generacion.to_le_bytes());
        let s = suma(&b[..56]);
        b[56..64].copy_from_slice(&s.to_le_bytes());
        b
    }

    /// `None` si la firma, la versión, la capacidad esperada, la suma o la
    /// coherencia de los contadores no cuadran.
    fn decodificar(b: &[u8; TAMANO_CABECERA], capacidad_esperada: u32) -> Option<Cabecera> {
        if leer_u64(b, 0) != FIRMA || leer_u32(b, 8) != VERSION {
            return None;
        }
        if leer_u64(b, 56) != suma(&b[..56]) {
            return None;
        }
        let cabecera = Cabecera {
            capacidad: leer_u32(b, 12),
            inicio: leer_u64(b, 16),
            fin: leer_u64(b, 24),
            secuencia: leer_u64(b, 32),
            generacion: leer_u64(b, 40),
        };
        if cabecera.capacidad != capacidad_esperada
            || cabecera.fin < cabecera.inicio
            || cabecera.fin - cabecera.inicio > u64::from(cabecera.capacidad)
        {
            return None;
        }
        Some(cabecera)
    }
}

// ---------------------------------------------------------------------------
// Anillo
// ---------------------------------------------------------------------------

struct Anillo {
    /// Inicio de la región (cabeceras seguidas del anillo de datos).
    base: *mut u8,
    capacidad: usize,
    inicio: u64,
    fin: u64,
    /// Secuencia de la próxima entrada.
    secuencia: u64,
    /// Entradas que hay ahora en el anillo.
    cantidad: u64,
    generacion: u64,
}

// SEGURIDAD: `base` apunta a memoria global exclusiva del registro y todo
// acceso pasa por el candado `ANILLO`.
unsafe impl Send for Anillo {}

/// Entrada decodificada de su cabecera de 24 bytes.
struct EntradaCab {
    secuencia: u64,
    instante: i64,
    cpu: u16,
    nivel: u8,
    largo: usize,
}

impl Anillo {
    const VACIO: Anillo = Anillo {
        base: core::ptr::null_mut(),
        capacidad: 0,
        inicio: 0,
        fin: 0,
        secuencia: 0,
        cantidad: 0,
        generacion: 0,
    };

    fn listo(&self) -> bool {
        !self.base.is_null()
    }

    /// Copia `destino.len()` bytes del anillo desde la posición lógica `pos`.
    fn leer(&self, pos: u64, destino: &mut [u8]) {
        let desde = (pos % self.capacidad as u64) as usize;
        let primera = destino.len().min(self.capacidad - desde);
        // SEGURIDAD: `base` cubre `DESPLAZAMIENTO_DATOS + capacidad` bytes; los
        // dos trozos quedan dentro del anillo y `destino` es un `&mut` propio.
        unsafe {
            let datos = self.base.add(DESPLAZAMIENTO_DATOS);
            core::ptr::copy_nonoverlapping(datos.add(desde), destino.as_mut_ptr(), primera);
            core::ptr::copy_nonoverlapping(datos, destino.as_mut_ptr().add(primera), destino.len() - primera);
        }
    }

    /// Escribe en el anillo desde la posición lógica `pos` y lo manda a la RAM.
    fn escribir(&self, pos: u64, origen: &[u8]) {
        let desde = (pos % self.capacidad as u64) as usize;
        let primera = origen.len().min(self.capacidad - desde);
        // SEGURIDAD: igual que en `leer`; además esta zona del anillo está
        // libre (fuera de [inicio, fin)) y el candado impide otros escritores.
        unsafe {
            let datos = self.base.add(DESPLAZAMIENTO_DATOS);
            core::ptr::copy_nonoverlapping(origen.as_ptr(), datos.add(desde), primera);
            core::ptr::copy_nonoverlapping(origen.as_ptr().add(primera), datos, origen.len() - primera);
            vaciar_cache(datos.add(desde), primera);
            vaciar_cache(datos, origen.len() - primera);
        }
    }

    fn leer_cabecera_entrada(&self, pos: u64) -> Option<EntradaCab> {
        let mut b = [0u8; CABECERA_ENTRADA];
        self.leer(pos, &mut b);
        let largo = leer_u32(&b, 20) as usize;
        if largo > LARGO_MAXIMO_TEXTO {
            return None;
        }
        Some(EntradaCab {
            secuencia: leer_u64(&b, 0),
            instante: leer_u64(&b, 8) as i64,
            cpu: leer_u16(&b, 16),
            nivel: b[18],
            largo,
        })
    }

    /// Escribe la cabecera del anillo en el turno que le toca (A o B).
    fn publicar(&mut self) {
        self.generacion = self.generacion.wrapping_add(1);
        let cabecera = Cabecera {
            capacidad: self.capacidad as u32,
            inicio: self.inicio,
            fin: self.fin,
            secuencia: self.secuencia,
            generacion: self.generacion,
        };
        let bytes = cabecera.codificar();
        let turno = (self.generacion & 1) as usize;
        // SEGURIDAD: las dos cabeceras ocupan los primeros 128 bytes de la
        // región, que `base` cubre; el candado impide otros escritores.
        unsafe {
            let destino = self.base.add(turno * TAMANO_CABECERA);
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), destino, TAMANO_CABECERA);
            vaciar_cache(destino, TAMANO_CABECERA);
        }
    }

    fn leer_cabecera_region(base: *const u8, turno: usize, capacidad: u32) -> Option<Cabecera> {
        let mut bytes = [0u8; TAMANO_CABECERA];
        // SEGURIDAD: la región cubre al menos 128 bytes de cabeceras.
        unsafe {
            core::ptr::copy_nonoverlapping(base.add(turno * TAMANO_CABECERA), bytes.as_mut_ptr(), TAMANO_CABECERA);
        }
        Cabecera::decodificar(&bytes, capacidad)
    }

    /// Toma la región `base` de `tamano` bytes. Si trae un registro válido de
    /// antes, devuelve su cabecera.
    ///
    /// # Seguridad
    /// `base` debe apuntar a `tamano` bytes escribibles y mapeados que nadie
    /// más use, con `tamano > DESPLAZAMIENTO_DATOS`.
    unsafe fn tomar_region(&mut self, base: *mut u8, tamano: usize) -> Option<Cabecera> {
        let capacidad = tamano - DESPLAZAMIENTO_DATOS;
        self.base = base;
        self.capacidad = capacidad;
        CAPACIDAD_ANILLO.store(capacidad as u64, Ordering::Relaxed);
        let a = Anillo::leer_cabecera_region(base, 0, capacidad as u32);
        let b = Anillo::leer_cabecera_region(base, 1, capacidad as u32);
        match (a, b) {
            (Some(a), Some(b)) => Some(if a.generacion >= b.generacion { a } else { b }),
            (a, b) => a.or(b),
        }
    }

    /// Deja el anillo vacío y con cabecera válida.
    fn reiniciar(&mut self, generacion: u64) {
        self.inicio = 0;
        self.fin = 0;
        self.secuencia = 0;
        self.cantidad = 0;
        self.generacion = generacion;
        TOTAL_ENTRADAS.store(0, Ordering::Relaxed);
        TOTAL_PERDIDAS.store(0, Ordering::Relaxed);
        BYTES_USADOS.store(0, Ordering::Relaxed);
        self.publicar();
    }

    fn agregar(&mut self, nivel: Nivel, instante: i64, cpu: usize, texto: &[u8]) {
        if !self.listo() {
            return;
        }
        let largo = texto.len().min(LARGO_MAXIMO_TEXTO);
        let total = (CABECERA_ENTRADA + largo) as u64;

        // Hacer sitio descartando las entradas más viejas.
        let antes = self.cantidad;
        while self.cantidad > 0 && (self.fin - self.inicio) + total > self.capacidad as u64 {
            match self.leer_cabecera_entrada(self.inicio) {
                Some(vieja) => self.inicio += (CABECERA_ENTRADA + vieja.largo) as u64,
                // Entrada ilegible: se pierde todo lo anterior.
                None => self.inicio = self.fin,
            }
            self.cantidad -= 1;
            if self.inicio == self.fin {
                self.cantidad = 0;
            }
        }

        if self.cantidad < antes {
            TOTAL_PERDIDAS.fetch_add(antes - self.cantidad, Ordering::Relaxed);
        }

        let mut cabecera = [0u8; CABECERA_ENTRADA];
        cabecera[0..8].copy_from_slice(&self.secuencia.to_le_bytes());
        cabecera[8..16].copy_from_slice(&instante.to_le_bytes());
        cabecera[16..18].copy_from_slice(&(cpu.min(usize::from(u16::MAX)) as u16).to_le_bytes());
        cabecera[18] = nivel as u8;
        cabecera[20..24].copy_from_slice(&(largo as u32).to_le_bytes());

        self.escribir(self.fin, &cabecera);
        self.escribir(self.fin + CABECERA_ENTRADA as u64, &texto[..largo]);
        self.fin += total;
        self.secuencia += 1;
        self.cantidad += 1;
        TOTAL_ENTRADAS.store(self.secuencia, Ordering::Relaxed);
        BYTES_USADOS.store(self.fin - self.inicio, Ordering::Relaxed);
        self.publicar();
    }

    fn leer_desde(&self, secuencia: u64, destino: &mut [u8]) -> (usize, u64) {
        let mut pos = self.inicio;
        let mut actual = self.secuencia.saturating_sub(self.cantidad);
        let mut escritos = 0usize;
        while actual < self.secuencia {
            let Some(entrada) = self.leer_cabecera_entrada(pos) else {
                break;
            };
            let total = CABECERA_ENTRADA + entrada.largo;
            if actual >= secuencia {
                if escritos + total > destino.len() {
                    return (escritos, actual);
                }
                self.leer(pos, &mut destino[escritos..escritos + total]);
                escritos += total;
            }
            pos += total as u64;
            actual += 1;
        }
        (escritos, actual)
    }

    fn ultimas(&self, n: usize, salida: &mut dyn Write) -> fmt::Result {
        let saltar = self.cantidad.saturating_sub(n as u64);
        let mut pos = self.inicio;
        for indice in 0..self.cantidad {
            let Some(entrada) = self.leer_cabecera_entrada(pos) else {
                break;
            };
            if indice >= saltar {
                let mut texto = [0u8; LARGO_MAXIMO_TEXTO];
                self.leer(pos + CABECERA_ENTRADA as u64, &mut texto[..entrada.largo]);
                let texto = core::str::from_utf8(&texto[..entrada.largo]).unwrap_or("<texto no válido>");
                let (segundos, micros) = partir_instante(entrada.instante);
                let nivel = Nivel::desde_u8(entrada.nivel).map_or("?", Nivel::nombre);
                writeln!(salida, "[{}.{:06} cpu{}] {} {}", segundos, micros, entrada.cpu, nivel, texto)?;
            }
            pos += (CABECERA_ENTRADA + entrada.largo) as u64;
        }
        Ok(())
    }
}

static ANILLO: Candado<Anillo> = Candado::new(Anillo::VACIO);

fn partir_instante(nanosegundos: i64) -> (u64, u32) {
    let ns = nanosegundos.max(0) as u64;
    (ns / 1_000_000_000, ((ns % 1_000_000_000) / 1000) as u32)
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

/// Inicia el registro.
///
/// Usa la región persistente del cargador (o un anillo estático de 256 KiB si
/// no hay), rescata el contenido que dejó el arranque anterior si su cabecera
/// es válida y empieza un anillo nuevo. Hay que haber llamado antes a
/// `opciones::iniciar`; conviene llamar antes a `consola::iniciar`.
pub fn iniciar(info: &InfoArranque) {
    DEPURAR_EN_CONSOLA.store(opciones::bandera("depurar"), Ordering::Relaxed);

    let persistente = info.registro_previo != 0 && info.registro_previo_tamano as usize >= TAMANO_MINIMO_REGION;
    PERSISTENTE.store(persistente, Ordering::Relaxed);
    let (base, tamano) = if persistente {
        let tamano = (info.registro_previo_tamano as usize).min(TAMANO_REGION);
        let virtual_ = crate::memoria::fisica_a_virtual(crate::memoria::DirFisica(info.registro_previo));
        (virtual_, tamano)
    } else {
        (RESPALDO.puntero(), TAMANO_RESPALDO)
    };

    let recuperado;
    {
        let mut anillo = ANILLO.lock();
        if anillo.listo() {
            return;
        }
        // SEGURIDAD: la región persistente es de 1 MiB (o del tamaño que
        // declaró el cargador, ya acotado) mapeada en el mapa directo y de uso
        // exclusivo del registro; el respaldo es un arreglo estático propio.
        let previa = unsafe { anillo.tomar_region(base, tamano) };
        let generacion = previa.map_or(0, |c| c.generacion);
        recuperado = match previa {
            Some(cabecera) => copiar_previo(&anillo, &cabecera),
            None => 0,
        };
        anillo.reiniciar(generacion);
    }

    if persistente {
        crate::info!("registro: región persistente de {} bytes, {} bytes del arranque anterior", tamano, recuperado);
    } else {
        crate::info!("registro: sin región persistente, anillo propio de {} bytes", tamano);
    }
}

/// Copia al búfer estático lo que dejó el arranque anterior. Devuelve los bytes copiados.
fn copiar_previo(anillo: &Anillo, cabecera: &Cabecera) -> usize {
    if PREVIO_LISTO.load(Ordering::Acquire) {
        return PREVIO_LARGO.load(Ordering::Relaxed);
    }
    let largo = (cabecera.fin - cabecera.inicio) as usize;
    if largo == 0 || largo > TAMANO_REGION {
        return 0;
    }
    // SEGURIDAD: `PREVIO` mide `TAMANO_REGION` bytes, `largo` no lo excede, y
    // aún no se publicó (`PREVIO_LISTO` es falso), así que nadie lo lee.
    let destino = unsafe { core::slice::from_raw_parts_mut(PREVIO.puntero(), largo) };
    anillo.leer(cabecera.inicio, destino);
    PREVIO_LARGO.store(largo, Ordering::Relaxed);
    PREVIO_LISTO.store(true, Ordering::Release);
    largo
}

/// El registro del arranque anterior, en el formato de entradas de este
/// módulo, si sobrevivió. Solo lectura; no cambia en toda la vida del núcleo.
pub fn registro_previo() -> Option<&'static [u8]> {
    if !PREVIO_LISTO.load(Ordering::Acquire) {
        return None;
    }
    let largo = PREVIO_LARGO.load(Ordering::Relaxed);
    // SEGURIDAD: `PREVIO_LISTO` solo se enciende tras escribir los `largo`
    // bytes, y desde entonces nadie vuelve a escribir en `PREVIO`.
    Some(unsafe { core::slice::from_raw_parts(PREVIO.puntero(), largo) })
}

/// Avisa que la parte por CPU ya funciona: desde aquí los mensajes llevan el
/// índice real de la CPU (antes llevan 0).
pub fn cpu_lista() {
    CPU_LISTA.store(true, Ordering::Release);
}

/// Índice de la CPU que ejecuta, o 0 mientras `cpu_lista` no se haya llamado.
pub fn cpu_actual() -> usize {
    if CPU_LISTA.load(Ordering::Acquire) {
        crate::cpu::percpu::indice()
    } else {
        0
    }
}

/// Búfer fijo para dar formato sin memoria dinámica. Al llenarse, recorta en
/// un límite de carácter y termina con «…».
struct Mensaje {
    bytes: [u8; LARGO_MAXIMO_TEXTO],
    largo: usize,
    recortado: bool,
}

impl Mensaje {
    const PUNTOS: &'static str = "…";

    fn nuevo() -> Mensaje {
        Mensaje { bytes: [0; LARGO_MAXIMO_TEXTO], largo: 0, recortado: false }
    }

    fn texto(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.largo]).unwrap_or("")
    }
}

impl fmt::Write for Mensaje {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        if self.recortado {
            return Ok(());
        }
        // Se deja siempre sitio para los puntos suspensivos.
        let disponible = LARGO_MAXIMO_TEXTO - Mensaje::PUNTOS.len() - self.largo;
        let mut cuantos = texto.len();
        if cuantos > disponible {
            cuantos = disponible;
            while !texto.is_char_boundary(cuantos) {
                cuantos -= 1;
            }
            self.recortado = true;
        }
        self.bytes[self.largo..self.largo + cuantos].copy_from_slice(&texto.as_bytes()[..cuantos]);
        self.largo += cuantos;
        Ok(())
    }
}

/// Da formato al mensaje, lo guarda en el anillo y lo muestra en la consola.
/// Es lo que llaman las macros `info!`, `aviso!`, `error!` y `depurar!`.
pub fn registrar(nivel: Nivel, argumentos: fmt::Arguments<'_>) {
    let mut mensaje = Mensaje::nuevo();
    let _ = fmt::write(&mut mensaje, argumentos);
    if mensaje.recortado {
        let puntos = Mensaje::PUNTOS.as_bytes();
        let fin = mensaje.largo + puntos.len();
        mensaje.bytes[mensaje.largo..fin].copy_from_slice(puntos);
        mensaje.largo = fin;
    }
    let instante = crate::reloj::monotonico();
    let cpu = cpu_actual();

    // El candado del anillo se suelta antes de tocar la consola: nunca se
    // tienen los dos a la vez en este sentido.
    ANILLO.lock().agregar(nivel, instante, cpu, mensaje.texto().as_bytes());

    let sale = match nivel {
        Nivel::Depurar => DEPURAR_EN_CONSOLA.load(Ordering::Relaxed),
        Nivel::Info => INFORMAR_EN_CONSOLA.load(Ordering::Relaxed),
        _ => true,
    };
    if !sale {
        return;
    }
    let (inicio_color, fin_color) = match nivel {
        Nivel::Error => ("\x1b[31m", "\x1b[0m"),
        Nivel::Aviso => ("\x1b[33m", "\x1b[0m"),
        _ => ("", ""),
    };
    let (segundos, micros) = partir_instante(instante);
    let mut linea = Renglon { bytes: [0; LARGO_RENGLON], largo: 0 };
    let _ = fmt::write(
        &mut linea,
        format_args!("{}[{}.{:06} cpu{}] {}{}\n", inicio_color, segundos, micros, cpu, mensaje.texto(), fin_color),
    );
    consola::mensaje(linea.texto());
}

/// El arranque terminó y la consola es de quien usa la máquina: desde ahora lo
/// informativo queda solo en el registro, salvo con `pruebas` o `depurar`. Los
/// avisos y los errores siguen saliendo.
pub fn arranque_terminado() {
    if !opciones::bandera("pruebas") && !opciones::bandera("depurar") {
        INFORMAR_EN_CONSOLA.store(false, Ordering::Relaxed);
    }
}

/// Un mensaje con su instante, sus colores y su salto.
const LARGO_RENGLON: usize = LARGO_MAXIMO_TEXTO + 80;

struct Renglon {
    bytes: [u8; LARGO_RENGLON],
    largo: usize,
}

impl Renglon {
    fn texto(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.largo]).unwrap_or("")
    }
}

impl fmt::Write for Renglon {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        let fin = self.largo + texto.len();
        self.bytes.get_mut(self.largo..fin).ok_or(fmt::Error)?.copy_from_slice(texto.as_bytes());
        self.largo = fin;
        Ok(())
    }
}

/// Lo que el registro sabe de sí mismo, leído sin tomar su candado.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadisticasRegistro {
    /// Entradas escritas en este arranque (la secuencia de la próxima).
    pub entradas: u64,
    /// Entradas que se descartaron por falta de lugar antes de que alguien las
    /// leyera todas: las más viejas, cuando el anillo se llena.
    pub perdidas: u64,
    /// Bytes que ocupan ahora las entradas que quedan en el anillo.
    pub bytes_usados: u64,
    /// Bytes del anillo de datos (0 si el registro no se ha iniciado).
    pub capacidad: u64,
    /// Bytes del registro del arranque anterior que se rescataron.
    pub previo_bytes: u64,
    /// El anillo es la región persistente del cargador (si no, es el de respaldo).
    pub persistente: bool,
}

/// Estadísticas del registro. Solo lee contadores atómicos: no toma el
/// candado del anillo, así que sirve desde cualquier contexto y nunca traba
/// a quien está escribiendo un mensaje.
pub fn estadisticas() -> EstadisticasRegistro {
    EstadisticasRegistro {
        entradas: TOTAL_ENTRADAS.load(Ordering::Relaxed),
        perdidas: TOTAL_PERDIDAS.load(Ordering::Relaxed),
        bytes_usados: BYTES_USADOS.load(Ordering::Relaxed),
        capacidad: CAPACIDAD_ANILLO.load(Ordering::Relaxed),
        previo_bytes: if PREVIO_LISTO.load(Ordering::Acquire) { PREVIO_LARGO.load(Ordering::Relaxed) as u64 } else { 0 },
        persistente: PERSISTENTE.load(Ordering::Relaxed),
    }
}

/// Copia entradas completas, desde la de secuencia `secuencia` en adelante, a
/// `destino` (formato de entrada del encabezado de este módulo). Devuelve los
/// bytes copiados y la secuencia desde la que seguir leyendo la próxima vez.
///
/// Si `secuencia` es menor que la de la entrada más vieja que queda, se empieza
/// por esa. Solo se copian entradas enteras; con un `destino` de al menos
/// `TAMANO_MAXIMO_ENTRADA` bytes siempre se avanza.
pub fn leer_desde(secuencia: u64, destino: &mut [u8]) -> (usize, u64) {
    ANILLO.lock().leer_desde(secuencia, destino)
}

/// Escribe en `salida` las últimas `n` líneas del registro, una por entrada,
/// con el formato `[segundos.micros cpuN] NIVEL texto`.
///
/// Toma el candado del registro mientras escribe: `salida` no debe registrar
/// mensajes. Orden de candados: registro antes que consola.
pub fn ultimas_lineas(n: usize, salida: &mut dyn Write) -> fmt::Result {
    ANILLO.lock().ultimas(n, salida)
}

/// Toma el registro aunque otra CPU (ya detenida) lo tuviera tomado. Solo
/// para el pánico, con las demás CPU detenidas.
pub fn modo_panico() {
    if let Some(guarda) = ANILLO.try_lock() {
        drop(guarda);
        return;
    }
    // SEGURIDAD: se llama solo desde el pánico con las demás CPU detenidas; el
    // anillo se actualiza dejando `fin` para el final, así que lo que quedó a
    // medias no invalida las entradas ya escritas.
    unsafe { ANILLO.forzar_desbloqueo() };
}

/// Registra un mensaje informativo.
#[macro_export]
macro_rules! info {
    ($($argumentos:tt)*) => {
        $crate::registro::registrar($crate::registro::Nivel::Info, ::core::format_args!($($argumentos)*))
    };
}

/// Registra un aviso (se muestra en amarillo).
#[macro_export]
macro_rules! aviso {
    ($($argumentos:tt)*) => {
        $crate::registro::registrar($crate::registro::Nivel::Aviso, ::core::format_args!($($argumentos)*))
    };
}

/// Registra un error (se muestra en rojo).
#[macro_export]
macro_rules! error {
    ($($argumentos:tt)*) => {
        $crate::registro::registrar($crate::registro::Nivel::Error, ::core::format_args!($($argumentos)*))
    };
}

/// Registra un mensaje de depuración (solo va a la consola con la opción `depurar`).
#[macro_export]
macro_rules! depurar {
    ($($argumentos:tt)*) => {
        $crate::registro::registrar($crate::registro::Nivel::Depurar, ::core::format_args!($($argumentos)*))
    };
}
