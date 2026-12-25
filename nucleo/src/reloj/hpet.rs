//! HPET: contador de alta frecuencia que sirve de referencia para calibrar el
//! TSC y como respaldo del reloj monotónico.
//!
//! Los comparadores quedan con sus interrupciones apagadas y el modo de
//! reemplazo heredado (IRQ 0 y 8) apagado, salvo donde el temporizador del
//! APIC se detiene en reposo hondo: ahí `relevo` usa el comparador 0.
//! Una lectura cuesta cientos de nanosegundos (registro sin caché), así que no
//! es el reloj de lectura frecuente.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use comun::llamadas::{Cache, Error};

use crate::acpi::{otras, tablas::mapear};

const REG_CAPACIDADES: usize = 0x000;
const REG_CONFIGURACION: usize = 0x010;
const REG_ESTADO_INTERRUPCIONES: usize = 0x020;
const REG_CONTADOR: usize = 0x0F0;
/// Los registros de cada comparador empiezan aquí y miden 0x20 bytes cada uno.
const REG_COMPARADORES: usize = 0x100;
const LARGO_COMPARADOR: usize = 0x20;
const LARGO_VENTANA: usize = 0x400;

const CONFIG_HABILITAR: u64 = 1 << 0;
const CONFIG_REEMPLAZO_HEREDADO: u64 = 1 << 1;
const CAPACIDAD_CONTADOR_64: u64 = 1 << 13;
/// En el registro de configuración de un comparador: interrupción habilitada y modo periódico.
const COMPARADOR_INT_HABILITADA: u64 = 1 << 2;
const COMPARADOR_PERIODICO: u64 = 1 << 3;
/// Interrupción por nivel (0: por flanco) y comparar solo 32 bits.
const COMPARADOR_NIVEL: u64 = 1 << 1;
const COMPARADOR_32_BITS: u64 = 1 << 8;
/// El registro del valor de un comparador, dentro de los suyos.
const VALOR_COMPARADOR: usize = 0x08;
/// El HPET puede tomar las IRQ 0 y 8.
const CAPACIDAD_REEMPLAZO: u64 = 1 << 15;
/// Lo menos que se pone por delante en un comparador: escribirlo tarda y uno
/// que quede atrás del contador no dispara hasta dar toda la vuelta.
const ADELANTO_MINIMO_NS: u64 = 5_000;
/// El periodo máximo permitido por la especificación: 100 ns.
const PERIODO_MAXIMO_FS: u64 = 0x05F5_E100;
/// Intentos de lectura antes de decidir que el contador no avanza.
const INTENTOS_AVANCE: u32 = 200_000;

/// Dirección virtual de los registros (0 = HPET sin iniciar).
static BASE: AtomicUsize = AtomicUsize::new(0);
static PERIODO_FS: AtomicU64 = AtomicU64::new(0);
static CONTADOR_64: AtomicBool = AtomicBool::new(false);

fn leer_registro(base: usize, desplazamiento: usize) -> u64 {
    // SEGURIDAD: `base` apunta a la ventana de registros del HPET mapeada sin
    // caché y alineada a 8 bytes; los desplazamientos usados son constantes
    // de 8 bytes dentro de la ventana.
    unsafe { read_volatile((base + desplazamiento) as *const u64) }
}

fn escribir_registro(base: usize, desplazamiento: usize, valor: u64) {
    // SEGURIDAD: igual que en `leer_registro`; se escribe en registros de un aparato.
    unsafe { write_volatile((base + desplazamiento) as *mut u64, valor) }
}

/// Inicia el HPET: lo mapea, lee el periodo, apaga comparadores y reemplazo
/// heredado, pone el contador en 0 y lo hace correr.
///
/// Falla con `NoEncontrado` si no hay tabla HPET, `NoSoportado` si sus
/// registros no están en memoria, y `Hardware` si el periodo no es válido o el
/// contador no avanza.
pub fn iniciar() -> Result<(), Error> {
    if BASE.load(Ordering::Acquire) != 0 {
        return Err(Error::YaExiste);
    }
    let tabla = otras::hpet().ok_or(Error::NoEncontrado)?;
    if tabla.espacio != 0 {
        return Err(Error::NoSoportado);
    }
    if tabla.direccion == 0 || tabla.direccion % 8 != 0 {
        return Err(Error::FormatoInvalido);
    }
    let base = mapear(tabla.direccion, LARGO_VENTANA, Cache::SinCache)?;

    let capacidades = leer_registro(base, REG_CAPACIDADES);
    let periodo = capacidades >> 32;
    if capacidades == u64::MAX || periodo == 0 || periodo > PERIODO_MAXIMO_FS {
        crate::aviso!(
            "HPET en {:#x}: capacidades {:#x} con periodo no válido",
            tabla.direccion,
            capacidades
        );
        return Err(Error::Hardware);
    }
    let comparadores = ((capacidades >> 8) & 0x1F) + 1;

    detener_y_cargar(base, capacidades, 0);

    PERIODO_FS.store(periodo, Ordering::Relaxed);
    CONTADOR_64.store(capacidades & CAPACIDAD_CONTADOR_64 != 0, Ordering::Relaxed);
    BASE.store(base, Ordering::Release);

    if !arrancar(base) {
        // Se deja el HPET detenido y se vuelve a declarar sin iniciar.
        escribir_registro(base, REG_CONFIGURACION, 0);
        BASE.store(0, Ordering::Release);
        crate::error!("HPET en {:#x}: el contador no avanza", tabla.direccion);
        return Err(Error::Hardware);
    }
    crate::info!(
        "HPET: {:#x}, {} comparadores, contador de {} bits, periodo {} fs ({} Hz)",
        tabla.direccion,
        comparadores,
        if contador_64() { 64 } else { 32 },
        periodo,
        frecuencia_hz()
    );
    Ok(())
}

/// Deja el HPET detenido, con el reemplazo heredado apagado, ningún
/// comparador que interrumpa, el estado de interrupciones limpio y el contador
/// principal en `contador`.
fn detener_y_cargar(base: usize, capacidades: u64, contador: u64) {
    // Detener el contador y apagar el reemplazo heredado.
    escribir_registro(base, REG_CONFIGURACION, 0);
    // Ningún comparador debe interrumpir.
    let comparadores = ((capacidades >> 8) & 0x1F) + 1;
    for n in 0..comparadores as usize {
        let desplazamiento = REG_COMPARADORES + LARGO_COMPARADOR * n;
        let configuracion = leer_registro(base, desplazamiento);
        escribir_registro(
            base,
            desplazamiento,
            configuracion & !(COMPARADOR_INT_HABILITADA | COMPARADOR_PERIODICO),
        );
    }
    // Estado de interrupciones: escribir 1 limpia.
    escribir_registro(base, REG_ESTADO_INTERRUPCIONES, u64::MAX);
    // Con el contador detenido se puede cargar.
    escribir_registro(base, REG_CONTADOR, contador);
}

/// Hace correr el contador (sin reemplazo heredado) y comprueba que avanza.
/// `BASE` y `CONTADOR_64` ya tienen que estar puestos: se lee con `leer_contador`.
fn arrancar(base: usize) -> bool {
    let configuracion = leer_registro(base, REG_CONFIGURACION) & !CONFIG_REEMPLAZO_HEREDADO;
    escribir_registro(base, REG_CONFIGURACION, configuracion | CONFIG_HABILITAR);
    let inicial = leer_contador();
    for _ in 0..INTENTOS_AVANCE {
        if leer_contador() != inicial {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

/// Vuelve a poner en marcha el HPET al despertar de S3, cuando el firmware
/// lo dejó detenido y con sus registros en el estado de encendido: misma
/// configuración que `iniciar` y el contador cargado con el equivalente a
/// `nanosegundos` (redondeado hacia arriba), para que `nanosegundos()` siga
/// desde ahí y no retroceda.
///
/// Falla con `EstadoIncorrecto` si el HPET no estaba iniciado y con `Hardware`
/// si ya no responde, cambió de periodo o su contador no avanza; en ese caso
/// queda detenido y declarado sin iniciar (`disponible()` da `false`).
pub(super) fn reanudar(nanosegundos: u64) -> Result<(), Error> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    let periodo = periodo_fs();
    let capacidades = leer_registro(base, REG_CAPACIDADES);
    if capacidades == u64::MAX || capacidades >> 32 != periodo {
        BASE.store(0, Ordering::Release);
        crate::error!(
            "HPET: al despertar de S3 sus capacidades son {:#x} (antes, periodo {} fs); queda sin usar",
            capacidades,
            periodo
        );
        return Err(Error::Hardware);
    }
    let ticks = (u128::from(nanosegundos) * 1_000_000).div_ceil(u128::from(periodo));
    let contador = u64::try_from(ticks).unwrap_or(u64::MAX) & mascara_contador();
    detener_y_cargar(base, capacidades, contador);
    if !arrancar(base) {
        escribir_registro(base, REG_CONFIGURACION, 0);
        BASE.store(0, Ordering::Release);
        crate::error!("HPET: al despertar de S3 el contador no avanza; queda sin usar");
        return Err(Error::Hardware);
    }
    Ok(())
}

/// `true` si el HPET está iniciado y corriendo.
pub fn disponible() -> bool {
    BASE.load(Ordering::Acquire) != 0
}

/// `true` si el contador principal es de 64 bits (si no, de 32 y se desborda
/// cada pocos minutos).
pub fn contador_64() -> bool {
    CONTADOR_64.load(Ordering::Relaxed)
}

/// Periodo del contador en femtosegundos (0 si no está iniciado).
pub fn periodo_fs() -> u64 {
    PERIODO_FS.load(Ordering::Relaxed)
}

/// Frecuencia del contador en Hz (0 si no está iniciado).
pub fn frecuencia_hz() -> u64 {
    match periodo_fs() {
        0 => 0,
        p => 1_000_000_000_000_000 / p,
    }
}

/// Máscara de los bits válidos del contador: para restar con envoltura
/// (`(b - a) & mascara`).
pub fn mascara_contador() -> u64 {
    if contador_64() { u64::MAX } else { 0xFFFF_FFFF }
}

/// Valor actual del contador principal (0 si no está iniciado).
pub fn leer_contador() -> u64 {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return 0;
    }
    if contador_64() {
        leer_registro(base, REG_CONTADOR)
    } else {
        // SEGURIDAD: igual que en `leer_registro`, pero de 32 bits: algunos
        // HPET de 32 bits no aceptan lecturas de 64.
        u64::from(unsafe { read_volatile((base + REG_CONTADOR) as *const u32) })
    }
}

/// Nanosegundos desde que se inició el contador (solo fiable de forma
/// continua si el contador es de 64 bits).
pub fn nanosegundos() -> u64 {
    let ticks = u128::from(leer_contador());
    let ns = ticks * u128::from(periodo_fs()) / 1_000_000;
    u64::try_from(ns).unwrap_or(u64::MAX)
}

// --- Comparador 0 (lo usa `relevo`) ------------------------------------------------------

/// El HPET corre y su comparador 0 puede ocupar la IRQ 0.
pub(super) fn admite_reemplazo() -> bool {
    let base = BASE.load(Ordering::Acquire);
    base != 0 && leer_registro(base, REG_CAPACIDADES) & CAPACIDAD_REEMPLAZO != 0
}

/// Da la IRQ 0 al comparador 0, por flanco y de un solo disparo, detenido.
pub(super) fn encender_reemplazo() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    detener_comparador();
    let configuracion = leer_registro(base, REG_CONFIGURACION);
    escribir_registro(base, REG_CONFIGURACION, configuracion | CONFIG_REEMPLAZO_HEREDADO);
}

pub(super) fn detener_comparador() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let configuracion = leer_registro(base, REG_COMPARADORES);
    escribir_registro(base, REG_COMPARADORES, configuracion & !COMPARADOR_INT_HABILITADA);
}

/// Hace que el comparador 0 interrumpa dentro de `ns` (a lo más tarde, en la
/// mitad de la vuelta de un contador de 32 bits; el disparo reprograma).
pub(super) fn programar_comparador(ns: u64) {
    /// Vueltas de escribir y comprobar que el valor quedó por delante.
    const INTENTOS: u32 = 8;
    let base = BASE.load(Ordering::Acquire);
    let periodo = periodo_fs();
    if base == 0 || periodo == 0 {
        return;
    }
    let previa = leer_registro(base, REG_COMPARADORES);
    let configuracion =
        (previa & !(COMPARADOR_PERIODICO | COMPARADOR_NIVEL)) | COMPARADOR_INT_HABILITADA | COMPARADOR_32_BITS;
    escribir_registro(base, REG_COMPARADORES, configuracion);
    let mut adelanto_ns = ns.max(ADELANTO_MINIMO_NS);
    for _ in 0..INTENTOS {
        let ticks = (u128::from(adelanto_ns) * 1_000_000).div_ceil(u128::from(periodo));
        let ticks = u64::try_from(ticks).unwrap_or(u64::MAX).clamp(1, u64::from(u32::MAX / 2));
        let inicio = leer_contador();
        let valor = inicio.wrapping_add(ticks) & 0xFFFF_FFFF;
        escribir_registro(base, REG_COMPARADORES + VALOR_COMPARADOR, valor);
        // Releerlo termina la escritura: algunos lo aplican un ciclo después.
        let _ = leer_registro(base, REG_COMPARADORES + VALOR_COMPARADOR);
        if (leer_contador().wrapping_sub(inicio) & 0xFFFF_FFFF) < ticks {
            return;
        }
        adelanto_ns = adelanto_ns.saturating_mul(2);
    }
    crate::error!("HPET: el comparador 0 no quedó por delante del contador en {INTENTOS} intentos");
}
