//! Colas de espera: dormir hasta que otro despierte, con plazo y con modos
//! de interrupción.
//!
//! # Protocolo (sin despertares perdidos)
//! El que espera, por cada vuelta: mete su nodo en la lista (bajo el candado
//! de la cola), suelta el candado, mira la condición, se marca bloqueado
//! (`planificador::preparar_bloqueo`), mira su motivo y, si nada cambió, se
//! bloquea.
//! El que despierta cambia primero lo que la condición mira y después llama a
//! `despertar_*`, que bajo el candado saca nodos y marca el motivo de cada
//! hilo con una comparación e intercambio (solo gana el primero: señal,
//! plazo vencido o error) antes de ponerlo listo. Si el despertar llega entre
//! la marca de bloqueo y el bloqueo, el bloqueo vuelve enseguida.
//!
//! La condición de `esperar_mientras` se evalúa sin el candado de la cola,
//! así que puede tomar candados propios.
//!
//! # Interrupción
//! - `Interrumpible::Si`: termina con `Interrumpido` si llega un aviso no
//!   enmascarado, se pide terminar el hilo o se lo expulsa del modo huésped
//!   mientras está en él.
//! - `Interrumpible::SoloTerminar`: solo por terminación.
//! - `Interrumpible::No`: nunca (solo despertar o plazo).
//! Quien entrega un aviso o pide terminar solo despierta al hilo
//! (`planificador::despertar`); el propio hilo comprueba la causa.
//!
//! Los nodos viven en la pila del que espera y no se mueven mientras están en
//! la lista. Antes de que `tareas` arranque (sin hilo actual), esperar gira
//! comprobando el plazo y la condición.

use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};

use comun::llamadas::{Error, Instante, PLAZO_INFINITO};

use super::hilo::Hilo;
use super::planificador;
use crate::sinc::Candado;

/// Modo de interrupción de una espera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrumpible {
    Si,
    No,
    SoloTerminar,
}

/// Motivos de un despertar (en `Hilo::motivo` o en el nodo).
pub(super) mod motivo {
    pub const ESPERANDO: u32 = 0;
    pub const SENAL: u32 = 1;
    pub const PLAZO: u32 = 2;
    /// Error entregado por `despertar_con`: `ERROR | código`.
    pub const ERROR: u32 = 0x100;
}

/// Holgura de los temporizadores de espera.
pub(super) const HOLGURA_ESPERA_NS: u64 = 50_000;

pub(super) struct Nodo {
    hilo: *const Hilo,
    siguiente: *mut Nodo,
    anterior: *mut Nodo,
    /// Prioridad codificada al encolar (orden de despertar).
    prioridad: u64,
    enlazado: bool,
    /// Motivo, para quien espera sin hilo (arranque).
    motivo: AtomicU32,
}

impl Nodo {
    fn nuevo(hilo: *const Hilo) -> Nodo {
        let prioridad = if hilo.is_null() {
            0
        } else {
            // SEGURIDAD: `hilo` es el hilo actual, vivo mientras espera.
            unsafe { (*hilo).prioridad().codificar() }
        };
        Nodo {
            hilo,
            siguiente: ptr::null_mut(),
            anterior: ptr::null_mut(),
            prioridad,
            enlazado: false,
            motivo: AtomicU32::new(motivo::ESPERANDO),
        }
    }

    fn motivo_de(&self) -> &AtomicU32 {
        if self.hilo.is_null() {
            &self.motivo
        } else {
            // SEGURIDAD: el hilo del nodo vive mientras el nodo exista.
            unsafe { &(*self.hilo).motivo }
        }
    }
}

struct Lista {
    primero: *mut Nodo,
    ultimo: *mut Nodo,
    cantidad: usize,
}

// SEGURIDAD: los nodos los mantiene vivos y quietos quien espera hasta que
// los saca; solo se recorren y cambian con el candado de la cola.
unsafe impl Send for Lista {}

impl Lista {
    /// Inserta por prioridad (detrás de los de igual prioridad).
    ///
    /// # Seguridad
    /// `nodo` es válido, no está en ninguna lista y no se mueve mientras esté.
    unsafe fn insertar(&mut self, nodo: *mut Nodo) {
        // SEGURIDAD: contrato de la función y de la lista.
        unsafe {
            let prioridad = (*nodo).prioridad;
            let mut despues = self.ultimo;
            while !despues.is_null() && (*despues).prioridad < prioridad {
                despues = (*despues).anterior;
            }
            let antes_de = if despues.is_null() { self.primero } else { (*despues).siguiente };
            (*nodo).anterior = despues;
            (*nodo).siguiente = antes_de;
            if despues.is_null() {
                self.primero = nodo;
            } else {
                (*despues).siguiente = nodo;
            }
            if antes_de.is_null() {
                self.ultimo = nodo;
            } else {
                (*antes_de).anterior = nodo;
            }
            (*nodo).enlazado = true;
        }
        self.cantidad += 1;
    }

    /// # Seguridad
    /// `nodo` está en esta lista.
    unsafe fn quitar(&mut self, nodo: *mut Nodo) {
        // SEGURIDAD: contrato de la función.
        unsafe {
            let (a, s) = ((*nodo).anterior, (*nodo).siguiente);
            if a.is_null() {
                self.primero = s;
            } else {
                (*a).siguiente = s;
            }
            if s.is_null() {
                self.ultimo = a;
            } else {
                (*s).anterior = a;
            }
            (*nodo).siguiente = ptr::null_mut();
            (*nodo).anterior = ptr::null_mut();
            (*nodo).enlazado = false;
        }
        self.cantidad -= 1;
    }

    /// Saca el primero y le entrega `m`. Devuelve `true` si el motivo quedó
    /// puesto (el que espera no se había ido ya por otra causa).
    fn despertar_primero(&mut self, m: u32) -> Option<bool> {
        let nodo = self.primero;
        if nodo.is_null() {
            return None;
        }
        // SEGURIDAD: nodo de esta lista, vivo mientras esté enlazado.
        unsafe { self.quitar(nodo) };
        // SEGURIDAD: el que espera no sale de su espera sin tomar este
        // candado para revisar su nodo, así que nodo e hilo siguen vivos.
        let nodo = unsafe { &*nodo };
        let puesto = nodo
            .motivo_de()
            .compare_exchange(motivo::ESPERANDO, m, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        if puesto && !nodo.hilo.is_null() {
            planificador::despertar_crudo(nodo.hilo);
        }
        Some(puesto)
    }
}

/// Cola de hilos dormidos.
pub struct ColaEspera {
    lista: Candado<Lista>,
}

impl Default for ColaEspera {
    fn default() -> ColaEspera {
        ColaEspera::nueva()
    }
}

impl ColaEspera {
    pub const fn nueva() -> ColaEspera {
        ColaEspera { lista: Candado::new(Lista { primero: ptr::null_mut(), ultimo: ptr::null_mut(), cantidad: 0 }) }
    }

    /// Duerme hasta un despertar de esta cola, el plazo o una interrupción.
    pub fn esperar(&self, plazo: Instante, modo: Interrumpible) -> Result<(), Error> {
        self.esperar_interno(None, plazo, modo)
    }

    /// Duerme mientras `condicion()` sea verdadera. Vuelve `Ok` cuando la
    /// encuentra falsa (se revisa después de cada despertar de la cola), o
    /// con error por plazo o interrupción.
    ///
    /// La condición se evalúa sin candados de la cola y con el hilo
    /// corriendo: puede tomar candados y cerrojos, pero no esperar en otra
    /// cola ni dormir.
    pub fn esperar_mientras(&self, condicion: impl Fn() -> bool, plazo: Instante, modo: Interrumpible) -> Result<(), Error> {
        self.esperar_interno(Some(&condicion), plazo, modo)
    }

    /// Despierta al primero (el de mayor prioridad). Devuelve `true` si
    /// despertó a alguien.
    pub fn despertar_uno(&self) -> bool {
        let mut lista = self.lista.lock();
        while let Some(puesto) = lista.despertar_primero(motivo::SENAL) {
            if puesto {
                return true;
            }
        }
        false
    }

    /// Despierta a todos. Devuelve cuántos.
    pub fn despertar_todos(&self) -> usize {
        self.despertar_con_motivo(motivo::SENAL)
    }

    /// Despierta a todos con un error: su espera devuelve `error`.
    pub fn despertar_con(&self, error: Error) -> usize {
        self.despertar_con_motivo(motivo::ERROR | (error as i64 as u32 & 0xFF))
    }

    fn despertar_con_motivo(&self, m: u32) -> usize {
        let mut lista = self.lista.lock();
        let mut cantidad = 0;
        while let Some(puesto) = lista.despertar_primero(m) {
            cantidad += usize::from(puesto);
        }
        cantidad
    }

    /// Indica si hay alguien esperando.
    pub fn hay_esperando(&self) -> bool {
        self.lista.lock().cantidad > 0
    }

    fn sacar_si_esta(&self, nodo: &mut Nodo) {
        let mut lista = self.lista.lock();
        if nodo.enlazado {
            // SEGURIDAD: enlazado en esta lista (solo se enlaza en ella).
            unsafe { lista.quitar(nodo) };
        }
    }

    fn esperar_interno(&self, condicion: Option<&dyn Fn() -> bool>, plazo: Instante, modo: Interrumpible) -> Result<(), Error> {
        let hilo = super::hilo_actual_crudo();
        if hilo.is_null() {
            return self.esperar_sin_hilo(condicion, plazo);
        }
        // SEGURIDAD: hilo actual, vivo mientras corre.
        let h = unsafe { &*hilo };
        if condicion.is_some_and(|c| !c()) {
            return Ok(());
        }
        if interrumpido(h, modo) {
            return Err(Error::Interrumpido);
        }
        h.motivo.store(motivo::ESPERANDO, Ordering::Release);
        let con_plazo = plazo != PLAZO_INFINITO;
        if con_plazo {
            if plazo <= crate::reloj::monotonico() {
                return Err(Error::PlazoVencido);
            }
            h.temporizador.armar(plazo, HOLGURA_ESPERA_NS, vencer, hilo as usize);
        }
        let mut nodo = Nodo::nuevo(hilo);
        let resultado = loop {
            {
                let mut lista = self.lista.lock();
                if !nodo.enlazado {
                    // SEGURIDAD: el nodo vive en esta pila y no se mueve hasta
                    // salir de esta función, que antes lo saca.
                    unsafe { lista.insertar(&raw mut nodo) };
                }
            }
            // La condición se mira con el nodo ya en la lista (un despertar
            // posterior queda marcado en el motivo) y sin estar bloqueado, así
            // que puede tomar candados y cerrojos propios.
            if condicion.is_some_and(|c| !c()) {
                break Ok(());
            }
            planificador::preparar_bloqueo();
            let m = h.motivo.load(Ordering::Acquire);
            if m == motivo::SENAL && condicion.is_some() {
                planificador::anular_bloqueo();
                h.motivo.store(motivo::ESPERANDO, Ordering::Release);
                continue;
            }
            if m != motivo::ESPERANDO {
                planificador::anular_bloqueo();
                break resultado_de(m, condicion);
            }
            if interrumpido(h, modo) {
                planificador::anular_bloqueo();
                break Err(Error::Interrumpido);
            }
            planificador::bloquear();
        };
        if con_plazo {
            h.temporizador.cancelar();
        }
        self.sacar_si_esta(&mut nodo);
        // Un despertar que llegó cuando ya salía con error no se usó: pasa al
        // siguiente (pudo ser de `despertar_uno`). El motivo ya no cambia:
        // los despertares lo marcan con el candado que `sacar_si_esta` tomó.
        if resultado.is_err() && h.motivo.load(Ordering::Acquire) == motivo::SENAL {
            self.despertar_uno();
        }
        h.motivo.store(motivo::ESPERANDO, Ordering::Release);
        resultado
    }

    /// Espera sin hilo actual (arranque): gira con interrupciones como estén.
    fn esperar_sin_hilo(&self, condicion: Option<&dyn Fn() -> bool>, plazo: Instante) -> Result<(), Error> {
        let mut nodo = Nodo::nuevo(ptr::null());
        let resultado = loop {
            {
                let mut lista = self.lista.lock();
                if !nodo.enlazado {
                    // SEGURIDAD: como en `esperar_interno`.
                    unsafe { lista.insertar(&raw mut nodo) };
                }
            }
            let m = nodo.motivo.swap(motivo::ESPERANDO, Ordering::AcqRel);
            if condicion.is_some_and(|c| !c()) {
                break Ok(());
            }
            if m == motivo::SENAL && condicion.is_none() {
                break Ok(());
            }
            if m & motivo::ERROR != 0 {
                break resultado_de(m, condicion);
            }
            if plazo != PLAZO_INFINITO && crate::reloj::monotonico() >= plazo {
                break Err(Error::PlazoVencido);
            }
            crate::cpu::registros::pausa();
        };
        self.sacar_si_esta(&mut nodo);
        resultado
    }
}

/// Resultado de una espera que terminó con el motivo `m`.
fn resultado_de(m: u32, condicion: Option<&dyn Fn() -> bool>) -> Result<(), Error> {
    match m {
        motivo::SENAL => Ok(()),
        motivo::PLAZO => {
            if condicion.is_some_and(|c| !c()) {
                Ok(())
            } else {
                Err(Error::PlazoVencido)
            }
        }
        m if m & motivo::ERROR != 0 => {
            Err(Error::desde_codigo(-i64::from(m & 0xFF)).unwrap_or(Error::Interno))
        }
        _ => Err(Error::Interno),
    }
}

/// Indica si la espera de `hilo` debe cortarse según `modo`.
pub(super) fn interrumpido(hilo: &Hilo, modo: Interrumpible) -> bool {
    match modo {
        Interrumpible::No => false,
        Interrumpible::SoloTerminar => hilo.terminacion_pedida(),
        // En modo huésped solo se espera dentro de un fallo de página del
        // huésped, que se repite solo: una expulsión también lo corta.
        Interrumpible::Si => {
            hilo.terminacion_pedida()
                || hilo.avisos().hay_pendiente_no_enmascarado()
                || (hilo.avisos().expulsion_pendiente() && hilo.huesped().en_huesped())
        }
    }
}

/// Temporizador de una espera: marca el plazo y despierta.
pub(super) fn vencer(dato: usize) {
    let hilo = dato as *const Hilo;
    // SEGURIDAD: el que espera cancela este temporizador (esperando a que
    // termine si corre en otra CPU) antes de salir de su espera.
    let h = unsafe { &*hilo };
    if h
        .motivo
        .compare_exchange(motivo::ESPERANDO, motivo::PLAZO, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        planificador::despertar_crudo(hilo);
    }
}

/// Duerme el hilo actual hasta `plazo`. `Ok` al vencer; `Interrumpido` según
/// `modo`.
pub fn dormir_hasta(plazo: Instante, modo: Interrumpible) -> Result<(), Error> {
    let hilo = super::hilo_actual_crudo();
    if hilo.is_null() {
        while crate::reloj::monotonico() < plazo {
            crate::cpu::registros::pausa();
        }
        return Ok(());
    }
    // SEGURIDAD: hilo actual.
    let h = unsafe { &*hilo };
    if interrumpido(h, modo) {
        return Err(Error::Interrumpido);
    }
    if plazo <= crate::reloj::monotonico() {
        return Ok(());
    }
    h.motivo.store(motivo::ESPERANDO, Ordering::Release);
    let con_plazo = plazo != PLAZO_INFINITO;
    if con_plazo {
        h.temporizador.armar(plazo, HOLGURA_ESPERA_NS, vencer, hilo as usize);
    }
    let resultado = loop {
        planificador::preparar_bloqueo();
        if h.motivo.load(Ordering::Acquire) == motivo::PLAZO {
            planificador::anular_bloqueo();
            break Ok(());
        }
        if interrumpido(h, modo) {
            planificador::anular_bloqueo();
            break Err(Error::Interrumpido);
        }
        planificador::bloquear();
    };
    if con_plazo {
        h.temporizador.cancelar();
    }
    h.motivo.store(motivo::ESPERANDO, Ordering::Release);
    resultado
}

/// Duerme `ns` nanosegundos (sin interrupción).
pub fn dormir_ns(ns: u64) {
    let plazo = crate::reloj::monotonico().saturating_add(i64::try_from(ns).unwrap_or(i64::MAX));
    // Sin interrupción, solo puede volver al vencer.
    let _ = dormir_hasta(plazo, Interrumpible::No);
}
