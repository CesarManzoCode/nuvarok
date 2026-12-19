//! Generador aleatorio criptográfico del núcleo.
//!
//! - Primitiva: ChaCha20 (RFC 8439), implementada aquí.
//! - Semilla: la del cargador, RDSEED/RDRAND si existen y variación del TSC.
//! - Borrado hacia adelante («fast key erasure»): cada petición usa el primer
//!   bloque de ChaCha20 para reemplazar la clave y el resto como salida, de
//!   modo que robar el estado después no revela lo ya entregado.
//! - Un estado por CPU, para no pelear por un candado: cada CPU deriva su
//!   clave del estado global con su índice y un contador, y la renueva cuando
//!   hay entropía nueva o tras un número de peticiones.
//! - Sin memoria dinámica.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::cpu::caracteristicas::{tiene_rdrand, tiene_rdseed};
use crate::cpu::registros::leer_tsc as leer_tsc_cpu;
use crate::registro::cpu_actual;
use crate::sinc::Candado;

/// CPU distintas con estado propio (el índice se toma módulo este número).
const MAX_CPUS: usize = 256;
/// Bytes que se entregan por cada reemplazo de clave.
const TROZO: usize = 4096;
/// Peticiones tras las que una CPU deriva de nuevo su clave.
const PETICIONES_POR_CLAVE: u32 = 4096;
/// Bytes tras los que una CPU deriva de nuevo su clave.
const BYTES_POR_CLAVE: u64 = 1 << 20;
/// Cada cuántas derivaciones se mezcla entropía nueva del hardware.
const DERIVACIONES_POR_ENTROPIA: u64 = 64;

// ---------------------------------------------------------------------------
// ChaCha20 (RFC 8439)
// ---------------------------------------------------------------------------

const CONSTANTES: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

/// Contador de ciclos (TSC).
#[allow(unused_unsafe)]
fn leer_tsc() -> u64 {
    // SEGURIDAD: leer el TSC no tiene efectos y está permitido en modo núcleo.
    unsafe { leer_tsc_cpu() }
}

/// Borra bytes de forma que el compilador no pueda omitirlo.
fn borrar(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SEGURIDAD: `byte` es una referencia válida y exclusiva; la escritura
        // volátil solo impide que se elimine el borrado.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn borrar_palabras(palabras: &mut [u32]) {
    for palabra in palabras.iter_mut() {
        // SEGURIDAD: igual que en `borrar`.
        unsafe { core::ptr::write_volatile(palabra, 0) };
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn cuarto(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    x[a] = x[a].wrapping_add(x[b]);
    x[d] ^= x[a];
    x[d] = x[d].rotate_left(16);
    x[c] = x[c].wrapping_add(x[d]);
    x[b] ^= x[c];
    x[b] = x[b].rotate_left(12);
    x[a] = x[a].wrapping_add(x[b]);
    x[d] ^= x[a];
    x[d] = x[d].rotate_left(8);
    x[c] = x[c].wrapping_add(x[d]);
    x[b] ^= x[c];
    x[b] = x[b].rotate_left(7);
}

fn palabra(bytes: &[u8], desde: usize) -> u32 {
    u32::from_le_bytes([bytes[desde], bytes[desde + 1], bytes[desde + 2], bytes[desde + 3]])
}

/// Función de bloque de ChaCha20: 64 bytes de flujo para (clave, contador, nonce).
fn bloque(clave: &[u8; 32], contador: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut inicial = [0u32; 16];
    inicial[..4].copy_from_slice(&CONSTANTES);
    for i in 0..8 {
        inicial[4 + i] = palabra(clave, 4 * i);
    }
    inicial[12] = contador;
    for i in 0..3 {
        inicial[13 + i] = palabra(nonce, 4 * i);
    }

    let mut x = inicial;
    for _ in 0..10 {
        // Rondas de columna.
        cuarto(&mut x, 0, 4, 8, 12);
        cuarto(&mut x, 1, 5, 9, 13);
        cuarto(&mut x, 2, 6, 10, 14);
        cuarto(&mut x, 3, 7, 11, 15);
        // Rondas diagonales.
        cuarto(&mut x, 0, 5, 10, 15);
        cuarto(&mut x, 1, 6, 11, 12);
        cuarto(&mut x, 2, 7, 8, 13);
        cuarto(&mut x, 3, 4, 9, 14);
    }

    let mut salida = [0u8; 64];
    for i in 0..16 {
        let valor = x[i].wrapping_add(inicial[i]);
        salida[4 * i..4 * i + 4].copy_from_slice(&valor.to_le_bytes());
    }
    borrar_palabras(&mut x);
    borrar_palabras(&mut inicial);
    salida
}

/// Comprueba la función de bloque con el vector de prueba de la sección 2.3.2
/// del RFC 8439 (primeras 16 bytes de la salida). Devuelve si coincide.
pub fn autoprueba() -> bool {
    let mut clave = [0u8; 32];
    for (i, byte) in clave.iter_mut().enumerate() {
        *byte = i as u8;
    }
    let nonce = [0, 0, 0, 0x09, 0, 0, 0, 0x4a, 0, 0, 0, 0];
    let salida = bloque(&clave, 1, &nonce);
    palabra(&salida, 0) == 0xe4e7_f110
        && palabra(&salida, 4) == 0x1559_3bd1
        && palabra(&salida, 8) == 0x1fdd_0f50
        && palabra(&salida, 12) == 0xc471_20a3
}

/// Reemplaza `clave` por una nueva y llena `destino` (hasta `TROZO` bytes) con
/// el flujo que sale después de ella. La clave vieja se pierde.
fn extraer(clave: &mut [u8; 32], destino: &mut [u8]) {
    let nonce = [0u8; 12];
    let mut primero = bloque(clave, 0, &nonce);

    let mut nueva = [0u8; 32];
    nueva.copy_from_slice(&primero[..32]);

    let inicial = destino.len().min(32);
    destino[..inicial].copy_from_slice(&primero[32..32 + inicial]);
    borrar(&mut primero);

    let mut escritos = inicial;
    let mut contador: u32 = 1;
    while escritos < destino.len() {
        let mut siguiente = bloque(clave, contador, &nonce);
        let cuantos = (destino.len() - escritos).min(64);
        destino[escritos..escritos + cuantos].copy_from_slice(&siguiente[..cuantos]);
        borrar(&mut siguiente);
        escritos += cuantos;
        contador = contador.wrapping_add(1);
    }

    clave.copy_from_slice(&nueva);
    borrar(&mut nueva);
}

/// Mezcla `datos` en `clave` con ChaCha20 como función de compresión: por cada
/// trozo de hasta 32 bytes, `clave = clave XOR bloque(clave XOR trozo)`. La
/// longitud total entra como nonce, de modo que datos de distinto largo dan
/// resultados distintos aunque coincidan en el principio.
fn mezclar(clave: &mut [u8; 32], datos: &[u8]) {
    let largo = datos.len() as u64;
    let mut nonce = [0u8; 12];
    nonce[..8].copy_from_slice(&largo.to_le_bytes());
    nonce[8..].copy_from_slice(b"mezc");

    let mut contador: u32 = 0;
    let mut resto = datos;
    loop {
        let cuantos = resto.len().min(32);
        let mut entrada = *clave;
        for i in 0..cuantos {
            entrada[i] ^= resto[i];
        }
        let mut salida = bloque(&entrada, contador, &nonce);
        for i in 0..32 {
            clave[i] ^= salida[i];
        }
        borrar(&mut entrada);
        borrar(&mut salida);

        resto = &resto[cuantos..];
        contador = contador.wrapping_add(1);
        if resto.is_empty() {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Fuentes de entropía del hardware
// ---------------------------------------------------------------------------

/// Un valor de RDRAND, con los reintentos que recomienda el fabricante.
fn rdrand() -> Option<u64> {
    if !tiene_rdrand() {
        return None;
    }
    for _ in 0..10 {
        let valor: u64;
        let exito: u8;
        // SEGURIDAD: `tiene_rdrand()` confirmó que la instrucción existe; solo
        // escribe los registros de salida y la bandera de acarreo (que se lee
        // justo después con `setc`).
        unsafe {
            asm!("rdrand {valor}", "setc {exito}",
                 valor = out(reg) valor, exito = out(reg_byte) exito,
                 options(nomem, nostack));
        }
        if exito != 0 {
            return Some(valor);
        }
    }
    None
}

/// Un valor de RDSEED, con reintentos acotados.
fn rdseed() -> Option<u64> {
    if !tiene_rdseed() {
        return None;
    }
    for _ in 0..100 {
        let valor: u64;
        let exito: u8;
        // SEGURIDAD: `tiene_rdseed()` confirmó que la instrucción existe; solo
        // escribe los registros de salida y la bandera de acarreo.
        unsafe {
            asm!("rdseed {valor}", "setc {exito}",
                 valor = out(reg) valor, exito = out(reg_byte) exito,
                 options(nomem, nostack));
        }
        if exito != 0 {
            return Some(valor);
        }
        core::hint::spin_loop();
    }
    None
}

/// Reúne entropía del hardware y de la variación del TSC y la mezcla en `clave`.
fn mezclar_hardware(clave: &mut [u8; 32]) {
    let mut reunido = [0u8; 64];

    // 32 bytes de RDSEED o, si falta o se agota, de RDRAND.
    for i in 0..4 {
        let valor = rdseed().or_else(rdrand).unwrap_or(0);
        reunido[8 * i..8 * i + 8].copy_from_slice(&valor.to_le_bytes());
    }
    // 4 lecturas del TSC separadas por trabajo variable: el ruido de los
    // últimos bits aporta algo aunque no haya instrucciones de azar.
    for i in 0..4 {
        let mut lectura = leer_tsc();
        for _ in 0..(lectura & 0x3f) {
            core::hint::spin_loop();
        }
        lectura ^= leer_tsc().rotate_left(17);
        reunido[32 + 8 * i..40 + 8 * i].copy_from_slice(&lectura.to_le_bytes());
    }
    mezclar(clave, &reunido);
    borrar(&mut reunido);
}

// ---------------------------------------------------------------------------
// Estado global y por CPU
// ---------------------------------------------------------------------------

struct Global {
    clave: [u8; 32],
    iniciado: bool,
    /// Derivaciones entregadas a las CPU (entra en cada derivación).
    derivaciones: u64,
}

/// Cambia cada vez que entra entropía nueva al estado global.
static GENERACION: AtomicU64 = AtomicU64::new(0);

static GLOBAL: Candado<Global> = Candado::new(Global { clave: [0; 32], iniciado: false, derivaciones: 0 });

impl Global {
    /// Mezcla la semilla y el hardware la primera vez (o solo la semilla después).
    fn sembrar(&mut self, semilla: &[u8]) {
        mezclar(&mut self.clave, semilla);
        mezclar_hardware(&mut self.clave);
        self.iniciado = true;
        GENERACION.fetch_add(1, Ordering::Release);
    }

    /// Clave nueva para la CPU `indice`, distinta de cualquier otra.
    fn derivar(&mut self, indice: usize) -> ([u8; 32], u64) {
        if !self.iniciado {
            self.sembrar(&[]);
        }
        self.derivaciones = self.derivaciones.wrapping_add(1);
        if self.derivaciones % DERIVACIONES_POR_ENTROPIA == 0 {
            mezclar_hardware(&mut self.clave);
            GENERACION.fetch_add(1, Ordering::Release);
        }

        let mut material = [0u8; 32];
        extraer(&mut self.clave, &mut material);

        // El índice de la CPU y el contador entran como nonce.
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&(indice as u32).to_le_bytes());
        nonce[4..].copy_from_slice(&self.derivaciones.to_le_bytes());
        let mut derivado = bloque(&material, 1, &nonce);
        let mut clave = [0u8; 32];
        clave.copy_from_slice(&derivado[..32]);
        borrar(&mut derivado);
        borrar(&mut material);
        (clave, GENERACION.load(Ordering::Acquire))
    }
}

struct PorCpu {
    clave: [u8; 32],
    listo: bool,
    generacion: u64,
    peticiones: u32,
    bytes: u64,
}

impl PorCpu {
    const NUEVO: PorCpu = PorCpu { clave: [0; 32], listo: false, generacion: 0, peticiones: 0, bytes: 0 };

    fn necesita_derivar(&self) -> bool {
        !self.listo
            || self.generacion != GENERACION.load(Ordering::Acquire)
            || self.peticiones >= PETICIONES_POR_CLAVE
            || self.bytes >= BYTES_POR_CLAVE
    }
}

static POR_CPU: [Candado<PorCpu>; MAX_CPUS] = [const { Candado::new(PorCpu::NUEVO) }; MAX_CPUS];

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

/// Siembra el generador con la semilla del cargador, el hardware y el TSC.
/// Se puede llamar de nuevo: la semilla se suma a lo que ya hay, sin quitarlo.
/// Si el cargador no consiguió semilla (todo ceros), igual se usa el hardware.
pub fn iniciar(semilla: &[u8; 32]) {
    GLOBAL.lock().sembrar(semilla);
    if !autoprueba() {
        crate::error!("azar: ChaCha20 no coincide con el vector de prueba del RFC 8439");
    }
}

/// Suma entropía nueva (tiempos de eventos, datos de aparatos…). El estado
/// global la absorbe y cada CPU renueva su clave en su próxima petición.
pub fn agregar_entropia(datos: &[u8]) {
    let mut global = GLOBAL.lock();
    mezclar(&mut global.clave, datos);
    let marca = leer_tsc().to_le_bytes();
    mezclar(&mut global.clave, &marca);
    GENERACION.fetch_add(1, Ordering::Release);
}

/// Llena `destino` con bytes aleatorios criptográficamente seguros.
pub fn llenar(destino: &mut [u8]) {
    let indice = cpu_actual() % MAX_CPUS;
    for trozo in destino.chunks_mut(TROZO) {
        let mut estado = POR_CPU[indice].lock();
        if estado.necesita_derivar() {
            // Orden de candados: el de la CPU antes que el global.
            let (clave, generacion) = GLOBAL.lock().derivar(indice);
            estado.clave = clave;
            estado.generacion = generacion;
            estado.listo = true;
            estado.peticiones = 0;
            estado.bytes = 0;
        }
        extraer(&mut estado.clave, trozo);
        estado.peticiones += 1;
        estado.bytes += trozo.len() as u64;
    }
}

/// Un número aleatorio de 64 bits.
pub fn u64_aleatorio() -> u64 {
    let mut bytes = [0u8; 8];
    llenar(&mut bytes);
    let valor = u64::from_le_bytes(bytes);
    borrar(&mut bytes);
    valor
}
