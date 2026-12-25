//! Avisos asíncronos: manejador, máscaras, envío y lectura de pendientes.
//!
//! # El manejador
//! `instalar` (o `registrar` + `activar` en cada hilo) deja instalada una
//! entrada en ensamblador, `nuvarok_entrada_aviso`. El núcleo la ejecuta en
//! el hilo avisado con `rdi = *mut MarcoAviso`; la entrada alinea la pila,
//! llama a la función Rust registrada con el marco y, cuando esta vuelve,
//! restaura el estado guardado en el marco con `AvisoVolver`. La función
//! puede cambiar los registros guardados en el marco antes de volver.
//!
//! El manejador es uno por proceso (`registrar`), pero cada hilo debe activarlo
//! para sí (`activar`), con su propia pila alterna: así un aviso no gasta la
//! pila del hilo interrumpido, que puede estar casi agotada.
//!
//! Los hilos nacen con todos los avisos enmascarados. Un hilo sin manejador
//! recibe los avisos como pendientes: interrumpen sus esperas con
//! `Interrumpido` y se leen con `pendientes` y `tomar`.
//!
//! Reglas para la función manejadora: corre en cualquier punto del hilo
//! interrumpido, así que no debe tomar un `Mutex` ni reservar memoria si ese
//! hilo pudiera estar dentro de ellos (se bloquearía a sí mismo); lo seguro
//! es dejar una nota en una variable atómica y despertar a otro hilo.

use core::arch::global_asm;
use core::mem;
use core::sync::atomic::{AtomicUsize, Ordering};

use comun::llamadas::{Error, Llamada, MarcoAviso, mapeo};

use crate::compartido::estaticos;
use crate::hilo;
use crate::llamada;
use crate::manija::{Hilo, Proceso};
use crate::memoria::{self, Region};

/// Función que atiende un aviso. Recibe el marco que dejó el núcleo.
pub type Manejador = fn(&mut MarcoAviso);

/// Pila alterna que usa `instalar` si no se pide otra.
pub const PILA_PREDETERMINADA: usize = 64 * 1024;
/// Pila alterna más chica que se concede (el marco y el estado vectorial caben
/// con holgura).
pub const PILA_MINIMA: usize = 16 * 1024;

/// Máscara con todos los avisos (el bit 0 no se usa).
pub const TODOS: u64 = !1;

/// Número de la llamada que restaura el marco.
const NUM_AVISO_VOLVER: u32 = Llamada::AvisoVolver as u32;

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    /// Dirección de la función Rust registrada (0 = ninguna).
    manejador: AtomicUsize,
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios { manejador: AtomicUsize::new(0) }
    }
}

/// Dirección de la función registrada.
fn manejador() -> &'static AtomicUsize {
    &estaticos().avisos.manejador
}

/// `true` si la función registrada está en el rango de direcciones dado.
pub(crate) fn registrado_en(inicio: usize, fin: usize) -> bool {
    (inicio..fin).contains(&manejador().load(Ordering::Acquire))
}

// Entrada que el núcleo ejecuta al entregar un aviso. No guarda nada: el marco
// que dejó el núcleo ya tiene todo el estado del hilo interrumpido, y esta
// entrada nunca vuelve por `ret` sino por `AvisoVolver`. `r12` conserva la
// dirección del marco durante la llamada a Rust (la ABI lo preserva).
global_asm!(
    ".pushsection .text.nuvarok_entrada_aviso,\"ax\",@progbits",
    ".global nuvarok_entrada_aviso",
    ".type nuvarok_entrada_aviso,@function",
    "nuvarok_entrada_aviso:",
    "    cld",
    "    mov r12, rdi",
    "    and rsp, -16",
    "    call {despachar}",
    "    mov rdi, r12",
    "    mov eax, {volver}",
    "    syscall",
    "    ud2",
    ".size nuvarok_entrada_aviso, . - nuvarok_entrada_aviso",
    ".popsection",
    despachar = sym despachar_aviso,
    volver = const NUM_AVISO_VOLVER,
);

unsafe extern "C" {
    /// Entrada en ensamblador (arriba). Solo se toma su dirección.
    fn nuvarok_entrada_aviso();
}

/// Llama a la función registrada con el marco; si no hay ninguna, no hace nada
/// (la entrada vuelve igual).
extern "C" fn despachar_aviso(marco: *mut MarcoAviso) {
    let direccion = self::manejador().load(Ordering::Acquire);
    if direccion == 0 || marco.is_null() {
        return;
    }
    // SEGURIDAD: `Propios::manejador` solo guarda direcciones de `Manejador` que
    // `registrar` convirtió con `as usize`.
    let manejador = unsafe { mem::transmute::<usize, Manejador>(direccion) };
    // SEGURIDAD: el núcleo entrega en `rdi` la dirección de un `MarcoAviso`
    // válido y de uso exclusivo del manejador hasta `AvisoVolver`.
    manejador(unsafe { &mut *marco });
}

/// Registra la función que atenderá los avisos de todos los hilos del proceso.
pub fn registrar(manejador: Manejador) {
    self::manejador().store(manejador as usize, Ordering::Release);
}

/// Activa el manejador registrado en el hilo actual. Con `pila_bytes > 0`
/// mapea una pila alterna (con un mínimo de `PILA_MINIMA`) que se libera con
/// `quitar` o al terminar el hilo; con 0 los avisos usan la pila del hilo.
pub fn activar(pila_bytes: usize) -> Result<(), Error> {
    if manejador().load(Ordering::Acquire) == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    // Si ya tenía una pila alterna se reemplaza.
    liberar_pila_del_hilo();
    let entrada = nuvarok_entrada_aviso as unsafe extern "C" fn() as usize as u64;
    if pila_bytes == 0 {
        // SEGURIDAD: la entrada cumple el contrato (rdi = marco, termina con
        // `AvisoVolver`); sin pila alterna no hay nada más que mantener.
        return unsafe { llamada::aviso_configurar(entrada, 0, 0) };
    }
    let region = Region::nueva(pila_bytes.max(PILA_MINIMA), mapeo::LEER | mapeo::ESCRIBIR)?;
    // SEGURIDAD: la entrada cumple el contrato; la pila alterna es una región
    // mapeada y escribible de uso exclusivo del hilo que queda registrada en su
    // bloque y no se desmapea mientras el manejador siga instalado.
    unsafe {
        llamada::aviso_configurar(entrada, region.direccion() as u64, region.largo() as u64)?
    };
    let (base, largo) = region.into_raw();
    let guardada = hilo::con_bloque(|bloque| {
        bloque.pila_avisos_base.store(base, Ordering::Relaxed);
        bloque.pila_avisos_largo.store(largo, Ordering::Relaxed);
    });
    if guardada.is_none() {
        // Sin bloque no se puede recordar la pila: se deja el manejador sin
        // pila alterna antes de liberarla.
        // SEGURIDAD: entrada 0 quita el manejador y no exige nada más.
        let _ = unsafe { llamada::aviso_configurar(0, 0, 0) };
        // SEGURIDAD: la región es la recién mapeada y ya no está en uso.
        let _ = unsafe { memoria::desmapear(base, largo) };
        return Err(Error::EstadoIncorrecto);
    }
    Ok(())
}

/// Registra el manejador y lo activa en el hilo actual con la pila alterna
/// predeterminada o la pedida (0 = sin pila alterna).
pub fn instalar(manejador: Manejador, pila_bytes: usize) -> Result<(), Error> {
    registrar(manejador);
    activar(pila_bytes)
}

/// Quita el manejador del hilo actual (sus avisos vuelven a quedar pendientes)
/// y libera su pila alterna.
pub fn quitar() -> Result<(), Error> {
    // SEGURIDAD: entrada 0 quita el manejador y no exige nada más.
    unsafe { llamada::aviso_configurar(0, 0, 0)? };
    liberar_pila_del_hilo();
    Ok(())
}

/// Quita el manejador y desmapea la pila alterna del hilo actual, si la tiene.
/// Se llama también al terminar un hilo.
pub(crate) fn liberar_pila_del_hilo() {
    let (base, largo) = hilo::con_bloque(|bloque| {
        (
            bloque.pila_avisos_base.swap(0, Ordering::Relaxed),
            bloque.pila_avisos_largo.swap(0, Ordering::Relaxed),
        )
    })
    .unwrap_or((0, 0));
    if base == 0 {
        return;
    }
    // SEGURIDAD: entrada 0 quita el manejador y no exige nada más. Si falla, el
    // hilo ya no puede recibir avisos en esa pila y se libera igual.
    let _ = unsafe { llamada::aviso_configurar(0, 0, 0) };
    // SEGURIDAD: la región es la pila alterna de este hilo, que dejó de estar
    // instalada en la línea anterior.
    let _ = unsafe { memoria::desmapear(base, largo) };
}

/// Restaura el estado guardado en el marco y continúa allí. No vuelve.
///
/// # Seguridad
/// `marco` debe ser el que el núcleo entregó al manejador actual.
pub unsafe fn volver(marco: *mut MarcoAviso) -> ! {
    // SEGURIDAD: la exige quien llama.
    unsafe { llamada::aviso_volver(marco) }
}

// ---------------------------------------------------------------------------
// Máscaras y envío
// ---------------------------------------------------------------------------

/// Máscara de un número de aviso (1..=63); 0 si el número no es válido.
pub const fn bit(numero: u32) -> u64 {
    if numero == 0 || numero > 63 {
        0
    } else {
        1u64 << numero
    }
}

/// Bloquea y desbloquea avisos del hilo actual; devuelve la máscara anterior.
pub fn mascara(bloquear: u64, desbloquear: u64) -> Result<u64, Error> {
    llamada::aviso_mascara(bloquear, desbloquear)
}

/// Máscara de avisos bloqueados del hilo actual.
pub fn mascara_actual() -> Result<u64, Error> {
    mascara(0, 0)
}

/// Bloquea los avisos de la máscara; devuelve la máscara anterior.
pub fn bloquear(avisos: u64) -> Result<u64, Error> {
    mascara(avisos, 0)
}

/// Desbloquea los avisos de la máscara; devuelve la máscara anterior.
pub fn desbloquear(avisos: u64) -> Result<u64, Error> {
    mascara(0, avisos)
}

/// Bloquea avisos mientras viva; al soltarla desbloquea los que ella bloqueó.
#[derive(Debug)]
pub struct SinAvisos {
    bloqueados_por_mi: u64,
}

/// Bloquea los avisos de la máscara hasta soltar la guarda devuelta.
pub fn bloquear_en_alcance(avisos: u64) -> Result<SinAvisos, Error> {
    let anterior = bloquear(avisos)?;
    Ok(SinAvisos {
        bloqueados_por_mi: avisos & !anterior,
    })
}

impl Drop for SinAvisos {
    fn drop(&mut self) {
        if self.bloqueados_por_mi != 0 {
            // Si falla (el núcleo no deja desbloquear) no hay nada más que hacer.
            let _ = desbloquear(self.bloqueados_por_mi);
        }
    }
}

/// Envía un aviso a un hilo (requiere el derecho `AVISAR`).
pub fn enviar(hilo: &Hilo, numero: u32, dato: u64) -> Result<(), Error> {
    llamada::aviso_enviar(hilo.en_bruto(), numero, dato)
}

/// Envía un aviso a un proceso; lo recibe un hilo que no lo bloquee.
pub fn enviar_proceso(proceso: &Proceso, numero: u32, dato: u64) -> Result<(), Error> {
    llamada::aviso_enviar_proceso(proceso.en_bruto(), numero, dato)
}

/// Máscara de avisos pendientes del hilo actual.
pub fn pendientes() -> Result<u64, Error> {
    llamada::aviso_pendientes()
}

/// Un aviso consumido con `tomar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aviso {
    pub numero: u32,
    pub dato: u64,
}

/// Consume, de forma atómica, el aviso pendiente de menor número dentro de la
/// máscara (aunque esté bloqueado). `None` si no hay.
pub fn tomar(mascara: u64) -> Result<Option<Aviso>, Error> {
    match llamada::aviso_tomar(mascara) {
        Ok((numero, dato)) => Ok(Some(Aviso { numero, dato })),
        Err(Error::NoEncontrado) => Ok(None),
        Err(e) => Err(e),
    }
}
