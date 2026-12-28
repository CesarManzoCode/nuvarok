//! KVM: el reloj de anfitrión (`kvmclock`) y el fin de interrupción sin salir
//! de la máquina virtual (`PV EOI`).
//!
//! Con `async-pf`, cuando un programa toca una página que el anfitrión tiene que
//! traer de disco, llega un fallo de página con un número en CR2: el hilo duerme
//! hasta que la interrupción de «página lista» trae ese número, y mientras corre
//! otro. Solo se pide para los fallos de modo usuario.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::PLAZO_INFINITO;

use crate::cpu::{self, MAX_CPUS, MarcoInterrupcion, interrupciones, msr, percpu, registros};
use crate::memoria::{self, DirFisica, PAGINA, fisica::Zona};
use crate::sinc::{Candado, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible};

const MSR_SYSTEM_TIME_NEW: u32 = 0x4b56_4d01;
const MSR_PV_EOI_EN: u32 = 0x4b56_4d04;
const MSR_APF_EN: u32 = 0x4b56_4d02;
const MSR_APF_VECTOR: u32 = 0x4b56_4d06;
const MSR_APF_ACUSE: u32 = 0x4b56_4d07;
const APF_HABILITADO: u64 = 1 << 0;
const APF_LISTA_POR_INTERRUPCION: u64 = 1 << 3;
const CARACTERISTICA_APF: u32 = 1 << 4;
const CARACTERISTICA_APF_INTERRUPCION: u32 = 1 << 14;
/// En `flags`: el fallo de página en curso es de una página que se está trayendo.
const PAGINA_AUSENTE: u32 = 1;
/// Un número que despierta a todos.
const TODOS: u32 = u32::MAX;
/// Esperas a la vez; las que no quepan las resuelve el anfitrión deteniendo la CPU.
const ESPERAS: usize = 128;
/// Bits de EAX en la hoja base + 1.
const CARACTERISTICA_RELOJ: u32 = 1 << 3;
const CARACTERISTICA_PV_EOI: u32 = 1 << 6;

/// Cada CPU tiene un tramo de 64 bytes: su estructura `pvclock` (32) y la
/// palabra de `PV EOI` (en el byte 32).
const TRAMO: usize = 64;
const EOI_EN_TRAMO: usize = 32;

/// Dirección física de los tramos; 0, sin reservar.
static TRAMOS: AtomicU64 = AtomicU64::new(0);
static PV_EOI: AtomicBool = AtomicBool::new(false);
static RELOJ: AtomicBool = AtomicBool::new(false);

fn caracteristica(bit: u32) -> bool {
    super::hoja(1).is_some_and(|h| h.eax & bit != 0)
}

fn tramos() -> Option<u64> {
    let ya = TRAMOS.load(Ordering::Acquire);
    if ya != 0 {
        return Some(ya);
    }
    let paginas = (MAX_CPUS * TRAMO).div_ceil(PAGINA as usize);
    let base = match memoria::fisica::reservar_contiguas(paginas, Zona::Normal, PAGINA) {
        Ok(base) => base,
        Err(e) => {
            crate::error!("anfitrión: sin memoria para el reloj y el fin de interrupción de KVM: {:?}", e);
            return None;
        }
    };
    // SEGURIDAD: `paginas` contiguas recién reservadas, en el mapa directo.
    unsafe { core::ptr::write_bytes(memoria::fisica_a_virtual(base), 0, paginas * PAGINA as usize) };
    match TRAMOS.compare_exchange(0, base.0, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Some(base.0),
        Err(otro) => {
            memoria::fisica::liberar_contiguas(base, paginas);
            Some(otro)
        }
    }
}

fn tramo_de(indice: usize) -> Option<u64> {
    let base = TRAMOS.load(Ordering::Acquire);
    (base != 0 && indice < MAX_CPUS).then(|| base + (indice * TRAMO) as u64)
}

/// Registra en esta CPU su estructura de reloj. `false` sin `kvmclock`.
pub(super) fn iniciar_reloj() -> bool {
    if !caracteristica(CARACTERISTICA_RELOJ) || tramos().is_none() {
        return false;
    }
    if !registrar_reloj() {
        return false;
    }
    RELOJ.store(true, Ordering::Release);
    true
}

fn registrar_reloj() -> bool {
    let Some(tramo) = tramo_de(percpu::indice()) else { return false };
    // SEGURIDAD: el tramo es de esta CPU y no se libera: el anfitrión escribe
    // en él desde ahora.
    unsafe { msr::escribir_aqui(MSR_SYSTEM_TIME_NEW, tramo | 1) }
}

/// La estructura `pvclock` de esta CPU, para leer el reloj.
pub(super) fn pvclock_de_esta_cpu() -> Option<*const u8> {
    tramo_de(percpu::indice()).map(|t| memoria::fisica_a_virtual(DirFisica(t)).cast_const())
}

pub(super) fn iniciar_cpu() {
    if RELOJ.load(Ordering::Acquire) {
        registrar_reloj();
    }
    iniciar_ausencias();
    if !caracteristica(CARACTERISTICA_PV_EOI) || tramos().is_none() {
        return;
    }
    if let Some(tramo) = tramo_de(percpu::indice()) {
        // SEGURIDAD: la palabra es de esta CPU y no se libera.
        if unsafe { msr::escribir_aqui(MSR_PV_EOI_EN, (tramo + EOI_EN_TRAMO as u64) | 1) } {
            PV_EOI.store(true, Ordering::Release);
        }
    }
}

/// `true` si el anfitrión dijo que la interrupción en curso no necesita escribir
/// el EOI. Se llama desde un manejador, con las interrupciones apagadas.
#[inline]
pub fn fin_de_interrupcion_ahorrado() -> bool {
    if !PV_EOI.load(Ordering::Relaxed) {
        return false;
    }
    let Some(tramo) = tramo_de(cpu::percpu::indice()) else { return false };
    let palabra = memoria::fisica_a_virtual(DirFisica(tramo + EOI_EN_TRAMO as u64)).cast::<AtomicU32>();
    // SEGURIDAD: palabra alineada de un tramo que no se libera; solo la tocan
    // esta CPU y el anfitrión mientras ella está fuera.
    let palabra = unsafe { &*palabra };
    palabra.load(Ordering::Relaxed) & 1 != 0 && palabra.fetch_and(!1, Ordering::AcqRel) & 1 != 0
}

// --- Fallos de página asíncronos ----------------------------------------------------

struct Esperas {
    /// Números por los que duerme un hilo.
    dormidos: [u32; ESPERAS],
    /// Avisos de «lista» que llegaron antes de que el hilo se anotara.
    listas: [u32; ESPERAS],
    proxima_lista: usize,
}

/// 0 es un lugar libre: KVM no lo usa como número.
static ESPERAN: Candado<Esperas> = Candado::new(Esperas { dormidos: [0; ESPERAS], listas: [0; ESPERAS], proxima_lista: 0 });
static DESPIERTA: ColaEspera = ColaEspera::nueva();
/// Dirección física de las estructuras, 64 bytes por CPU; 0, sin reservar.
static AUSENCIAS: AtomicU64 = AtomicU64::new(0);
static VECTOR: Una<u8> = Una::nueva();

/// La estructura `kvm_vcpu_pv_apf_data` de una CPU: `flags` y `token`.
fn ausencia_de(indice: usize) -> Option<(u64, &'static AtomicU32, &'static AtomicU32)> {
    let base = AUSENCIAS.load(Ordering::Acquire);
    if base == 0 || indice >= MAX_CPUS {
        return None;
    }
    let fisica = base + (indice * TRAMO) as u64;
    let virtual_ = memoria::fisica_a_virtual(DirFisica(fisica)).cast::<AtomicU32>();
    // SEGURIDAD: dos palabras alineadas de páginas reservadas que no se liberan.
    Some(unsafe { (fisica, &*virtual_, &*virtual_.add(1)) })
}

fn preparar_ausencias() -> Option<u8> {
    if let Some(v) = VECTOR.intentar_obtener() {
        return Some(*v);
    }
    let paginas = (MAX_CPUS * TRAMO).div_ceil(PAGINA as usize);
    let base = memoria::fisica::reservar_contiguas(paginas, Zona::Normal, PAGINA).ok()?;
    // SEGURIDAD: `paginas` contiguas recién reservadas, en el mapa directo.
    unsafe { core::ptr::write_bytes(memoria::fisica_a_virtual(base), 0, paginas * PAGINA as usize) };
    let vector = interrupciones::reservar_vector().ok()?;
    if let Err(e) = interrupciones::registrar(vector, pagina_lista, 0) {
        crate::error!("anfitrión: sin vector para las páginas de KVM: {:?}", e);
        return None;
    }
    AUSENCIAS.store(base.0, Ordering::Release);
    let _ = VECTOR.iniciar(vector);
    Some(vector)
}

/// Pide en esta CPU los fallos asíncronos. Solo la de arranque prepara; las
/// demás llegan después.
fn iniciar_ausencias() {
    if !caracteristica(CARACTERISTICA_APF) || !caracteristica(CARACTERISTICA_APF_INTERRUPCION) {
        return;
    }
    let Some(vector) = preparar_ausencias() else { return };
    let Some((fisica, _, _)) = ausencia_de(percpu::indice()) else { return };
    // SEGURIDAD: el vector ya tiene manejador y la estructura es de esta CPU y
    // no se libera. El vector va antes que la habilitación.
    unsafe {
        if msr::escribir_aqui(MSR_APF_VECTOR, u64::from(vector)) {
            msr::escribir_aqui(MSR_APF_EN, fisica | APF_HABILITADO | APF_LISTA_POR_INTERRUPCION);
        }
    }
}

fn pagina_lista(_: &mut MarcoInterrupcion, _: usize) {
    let Some((_, _, numero)) = ausencia_de(percpu::indice()) else { return };
    let listo = numero.swap(0, Ordering::AcqRel);
    // SEGURIDAD: el MSR existe: esta interrupción solo llega si se habilitó.
    unsafe { msr::escribir_aqui(MSR_APF_ACUSE, 1) };
    if listo == 0 {
        return;
    }
    {
        let mut e = ESPERAN.lock();
        if listo == TODOS {
            e.dormidos = [0; ESPERAS];
        } else if let Some(d) = e.dormidos.iter_mut().find(|d| **d == listo) {
            *d = 0;
        } else {
            let i = e.proxima_lista;
            e.listas[i] = listo;
            e.proxima_lista = (i + 1) % ESPERAS;
        }
    }
    DESPIERTA.despertar_todos();
}

/// Si el fallo de página de usuario en curso es de una página que el anfitrión
/// está trayendo, duerme hasta que esté y devuelve `true`: el acceso se repite.
/// Se llama con las interrupciones apagadas y vuelve igual.
pub fn esperar_pagina(cr2: u64) -> bool {
    let Some((_, banderas, _)) = ausencia_de(percpu::indice()) else { return false };
    if banderas.load(Ordering::Acquire) & PAGINA_AUSENTE == 0 {
        return false;
    }
    banderas.store(0, Ordering::Release);
    let numero = cr2 as u32;
    let lugar = {
        let mut e = ESPERAN.lock();
        if let Some(l) = e.listas.iter_mut().find(|l| **l == numero) {
            *l = 0;
            return true;
        }
        match e.dormidos.iter().position(|&d| d == 0) {
            Some(i) => {
                e.dormidos[i] = numero;
                i
            }
            None => return true,
        }
    };
    // SEGURIDAD: el fallo venía de modo usuario, donde las interrupciones están
    // habilitadas y el hilo no tiene ningún candado.
    unsafe { registros::habilitar_interrupciones() };
    let esperado =
        DESPIERTA.esperar_mientras(|| ESPERAN.lock().dormidos[lugar] == numero, PLAZO_INFINITO, Interrumpible::SoloTerminar);
    registros::deshabilitar_interrupciones();
    if esperado.is_err() {
        // El hilo termina: el lugar queda libre.
        let mut e = ESPERAN.lock();
        if e.dormidos[lugar] == numero {
            e.dormidos[lugar] = 0;
        }
    }
    true
}
