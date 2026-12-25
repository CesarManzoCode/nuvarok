//! Lo que un programa enlazado dinámicamente recibe del cargador dinámico.
//!
//! El cargador dinámico (`usuario/cargador-dinamico`) arranca la entrada del
//! programa con `rdx` = dirección de un `EntornoDinamico`
//! (`comun::llamadas`); un programa static-pie que arranca el núcleo recibe
//! `rdx = 0`. `entrada` guarda aquí lo que trae el entorno antes de que nada
//! más corra, y lo usan:
//! - `hilo`: el bloque del hilo principal va en el puntero de hilo que ya
//!   preparó el cargador (con los bloques de TLS de todos los módulos debajo),
//!   y cada hilo nuevo reserva y llena sus bloques de TLS con `tls_iniciar`.
//! - `entrada`: al volver la función principal corre los finalizadores de
//!   todos los módulos (`finalizar`) antes de terminar el proceso.
//!
//! Los valores se escriben una sola vez, en el hilo principal, antes de crear
//! cualquier otro hilo; después solo se leen.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::{EntornoDinamico, RESERVA_BLOQUE_HILO, VERSION_ENTORNO_DINAMICO};

use crate::compartido::estaticos;

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    presente: AtomicBool,
    finalizar: AtomicU64,
    finalizado: AtomicBool,
    tls_tamano: AtomicU64,
    tls_alineacion: AtomicU64,
    tls_iniciar: AtomicU64,
    tp_principal: AtomicU64,
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios {
            presente: AtomicBool::new(false),
            finalizar: AtomicU64::new(0),
            finalizado: AtomicBool::new(false),
            tls_tamano: AtomicU64::new(0),
            tls_alineacion: AtomicU64::new(64),
            tls_iniciar: AtomicU64::new(0),
            tp_principal: AtomicU64::new(0),
        }
    }
}

fn propios() -> &'static Propios {
    &estaticos().dinamico
}

/// Guarda el entorno que llegó en `rdx`. `direccion = 0`: programa
/// static-pie, no hay nada que guardar. Un entorno incoherente termina el
/// programa con un pánico que dice qué llegó.
pub(crate) fn fijar(direccion: u64) {
    if direccion == 0 {
        return;
    }
    if direccion % core::mem::align_of::<EntornoDinamico>() as u64 != 0 {
        panic!("entorno dinámico en {:#x}, que no está alineada a 8", direccion);
    }
    // SEGURIDAD: el cargador dinámico pasa en `rdx` la dirección de un
    // `EntornoDinamico` suyo que vive todo el proceso (se comprobó que no es 0
    // y que está alineada); es `repr(C)` y solo tiene enteros.
    let entorno = unsafe { core::ptr::read(direccion as *const EntornoDinamico) };
    if entorno.version != VERSION_ENTORNO_DINAMICO {
        panic!(
            "entorno dinámico versión {}, la biblioteca habla la {}",
            entorno.version, VERSION_ENTORNO_DINAMICO
        );
    }
    let alineacion = entorno.tls_alineacion;
    if !alineacion.is_power_of_two()
        || alineacion < 64
        || entorno.tls_tamano % alineacion != 0
        || entorno.tp_principal == 0
        || entorno.tp_principal % alineacion != 0
        || (entorno.tls_tamano != 0 && entorno.tls_iniciar == 0)
    {
        panic!(
            "entorno dinámico incoherente: TLS de {} bytes alineado a {}, iniciador {:#x}, puntero de hilo principal {:#x}",
            entorno.tls_tamano, alineacion, entorno.tls_iniciar, entorno.tp_principal
        );
    }
    propios().finalizar.store(entorno.finalizar, Ordering::Relaxed);
    propios().tls_tamano.store(entorno.tls_tamano, Ordering::Relaxed);
    propios().tls_alineacion.store(alineacion, Ordering::Relaxed);
    propios().tls_iniciar.store(entorno.tls_iniciar, Ordering::Relaxed);
    propios().tp_principal.store(entorno.tp_principal, Ordering::Relaxed);
    propios().presente.store(true, Ordering::Release);
}

/// `true` si el programa lo arrancó el cargador dinámico.
pub fn presente() -> bool {
    propios().presente.load(Ordering::Acquire)
}

/// Puntero de hilo del hilo principal que preparó el cargador (con
/// `RESERVA_BLOQUE_HILO` bytes propios desde ahí), o `None`.
pub(crate) fn tp_principal() -> Option<usize> {
    if !presente() {
        return None;
    }
    Some(propios().tp_principal.load(Ordering::Relaxed) as usize)
}

/// Bytes de TLS bajo el puntero de hilo y alineación que pide el puntero de
/// hilo. Sin cargador dinámico: `(0, 64)`.
pub fn tls() -> (usize, usize) {
    if !presente() {
        return (0, 64);
    }
    (
        propios().tls_tamano.load(Ordering::Relaxed) as usize,
        propios().tls_alineacion.load(Ordering::Relaxed) as usize,
    )
}

/// Llena los bloques de TLS bajo `tp` (memoria en cero) con las imágenes
/// iniciales de todos los módulos. Sin TLS no hace nada.
///
/// # Seguridad
/// `[tp - tls().0, tp + 8)` debe ser memoria escribible, en cero y de uso
/// exclusivo de quien llama, y `tp` estar alineado a `tls().1`.
pub(crate) unsafe fn tls_iniciar(tp: usize) {
    let funcion = propios().tls_iniciar.load(Ordering::Relaxed);
    if !presente() || funcion == 0 {
        return;
    }
    // SEGURIDAD: el cargador dinámico entregó en `tls_iniciar` una
    // `extern "C" fn(u64)` suya que vive todo el proceso; quien llama cumple
    // lo que esa función pide de la memoria bajo `tp`.
    let iniciar: extern "C" fn(u64) = unsafe { core::mem::transmute(funcion as usize) };
    iniciar(tp as u64);
}

/// Corre los finalizadores de todos los módulos cargados (una sola vez). La
/// llama la entrada al volver la función principal; un programa que termina
/// por otro camino (`Proceso::salir`) puede llamarla antes. Sin cargador
/// dinámico no hace nada.
pub fn finalizar() {
    let funcion = propios().finalizar.load(Ordering::Relaxed);
    if !presente() || funcion == 0 || propios().finalizado.swap(true, Ordering::AcqRel) {
        return;
    }
    // SEGURIDAD: el cargador dinámico entregó en `finalizar` una
    // `extern "C" fn()` suya que vive todo el proceso.
    let finalizar: extern "C" fn() = unsafe { core::mem::transmute(funcion as usize) };
    finalizar();
}

/// El bloque de un hilo cabe en la reserva que deja el cargador sobre el
/// puntero de hilo principal.
pub(crate) const RESERVA: usize = RESERVA_BLOQUE_HILO as usize;
