//! `Cerrojo<T>`: exclusión mutua que duerme, con herencia de prioridad.
//!
//! La palabra del cerrojo guarda al dueño (puntero al hilo, alineado a 8)
//! más un bit de "hay quien espera". Sin competencia, tomar y soltar son una
//! comparación e intercambio. Con competencia, el que espera se encola por
//! prioridad en una `ColaConDueno` (y le dona su prioridad al dueño y a la
//! cadena, ver `tareas::herencia`) y duerme; al soltar, el dueño entrega el
//! cerrojo directamente al primero de la cola (nadie se lo puede adelantar).
//!
//! Antes de que el planificador corra (sin hilo actual) el cerrojo gira con
//! una ficha de arranque en lugar de dormir.
//!
//! Reglas: no se toma con interrupciones apagadas ni con un `Candado` tomado
//! (podría dormir); no se toma dos veces desde el mismo hilo (pánico); la
//! espera no se interrumpe. Un ciclo de esperas entre cerrojos es un error
//! del núcleo y termina en pánico con el aviso.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::cpu::registros;
use crate::tareas::herencia::{self, ColaConDueno, NodoHerencia};
use crate::tareas::{self, Hilo, planificador};

/// Bit de "hay hilos esperando".
const ESPERAN: usize = 1;
/// Dueño "arranque" (sin hilo actual): un valor que ningún hilo tiene.
const ARRANQUE: usize = 2;

pub struct Cerrojo<T: ?Sized> {
    palabra: AtomicUsize,
    cola: ColaConDueno,
    valor: UnsafeCell<T>,
}

// SEGURIDAD: el valor solo se toca con el cerrojo tomado (exclusión mutua),
// así que basta con que `T` se pueda mandar entre hilos.
unsafe impl<T: ?Sized + Send> Sync for Cerrojo<T> {}
// SEGURIDAD: igual que arriba.
unsafe impl<T: ?Sized + Send> Send for Cerrojo<T> {}

impl<T> Cerrojo<T> {
    pub const fn new(valor: T) -> Cerrojo<T> {
        Cerrojo { palabra: AtomicUsize::new(0), cola: ColaConDueno::nueva(), valor: UnsafeCell::new(valor) }
    }

    pub fn into_inner(self) -> T {
        self.valor.into_inner()
    }
}

impl<T: ?Sized> Cerrojo<T> {
    /// Toma el cerrojo (durmiendo si hace falta).
    pub fn lock(&self) -> GuardaCerrojo<'_, T> {
        let yo = tareas::hilo_actual_crudo();
        let marca = if yo.is_null() { ARRANQUE } else { yo as usize };
        if self.palabra.compare_exchange(0, marca, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            return GuardaCerrojo { cerrojo: self, marca };
        }
        if yo.is_null() {
            self.girar_arranque();
        } else {
            self.esperar(yo);
        }
        GuardaCerrojo { cerrojo: self, marca }
    }

    /// Toma el cerrojo solo si está libre.
    pub fn try_lock(&self) -> Option<GuardaCerrojo<'_, T>> {
        let yo = tareas::hilo_actual_crudo();
        let marca = if yo.is_null() { ARRANQUE } else { yo as usize };
        self.palabra
            .compare_exchange(0, marca, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| GuardaCerrojo { cerrojo: self, marca })
    }

    /// Suelta el cerrojo que el hilo actual tiene por una guarda viva, para
    /// que lo use otro mientras este espera algo.
    ///
    /// # Seguridad
    /// El hilo actual tiene el cerrojo, y ni él ni nadie que use su guarda
    /// toca el valor hasta que `retomar_prestado` vuelva; el valor queda
    /// coherente para otro dueño.
    pub(crate) unsafe fn soltar_prestado(&self) {
        let yo = tareas::hilo_actual_crudo();
        self.soltar(if yo.is_null() { ARRANQUE } else { yo as usize });
    }

    /// Vuelve a tomar el cerrojo soltado con `soltar_prestado`: la guarda de
    /// antes vuelve a valer y lo suelta al salir.
    ///
    /// # Seguridad
    /// Solo después de `soltar_prestado`, en el mismo hilo, una vez.
    pub(crate) unsafe fn retomar_prestado(&self) {
        core::mem::forget(self.lock());
    }

    /// Indica si alguien lo tiene (solo informativo).
    pub fn esta_tomado(&self) -> bool {
        self.palabra.load(Ordering::Relaxed) != 0
    }

    /// Acceso directo con `&mut self` (no hace falta tomarlo).
    pub fn get_mut(&mut self) -> &mut T {
        self.valor.get_mut()
    }

    fn girar_arranque(&self) {
        let mut vigilancia = crate::sinc::Vigilancia::nueva();
        while self.palabra.compare_exchange(0, ARRANQUE, Ordering::Acquire, Ordering::Relaxed).is_err() {
            if vigilancia.vuelta() {
                panic!("Cerrojo: el arranque esperó más de {} ns un cerrojo", crate::sinc::LIMITE_ESPERA_NS);
            }
        }
    }

    /// Camino lento: se encola, dona su prioridad y duerme hasta que el
    /// dueño le entregue el cerrojo.
    fn esperar(&self, yo: *const Hilo) {
        assert!(
            registros::interrupciones_habilitadas(),
            "Cerrojo: se quiso esperar un cerrojo con interrupciones apagadas (¿con un candado tomado?)"
        );
        let nodo = UnsafeCell::new(NodoHerencia::nuevo(yo));
        {
            let llave = herencia::llave();
            loop {
                let actual = self.palabra.load(Ordering::Acquire);
                if actual == 0 {
                    if self.palabra.compare_exchange(0, yo as usize, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                        return;
                    }
                    continue;
                }
                let dueno = actual & !ESPERAN;
                assert!(dueno != yo as usize, "Cerrojo: el mismo hilo lo tomó dos veces");
                if actual & ESPERAN == 0
                    && self
                        .palabra
                        .compare_exchange(actual, actual | ESPERAN, Ordering::AcqRel, Ordering::Relaxed)
                        .is_err()
                {
                    continue;
                }
                let dueno_hilo = if dueno == ARRANQUE { ptr::null() } else { dueno as *const Hilo };
                self.cola.fijar_dueno(&llave, dueno_hilo);
                // SEGURIDAD: el nodo vive en esta pila y no se mueve hasta que
                // el dueño lo saca (antes de marcarlo entregado); su hilo es el
                // actual.
                if let Err(error) = unsafe { self.cola.agregar(&llave, nodo.get()) } {
                    panic!("Cerrojo: no se puede esperar sin bloqueo mutuo ({error:?}): ciclo de cerrojos entre hilos");
                }
                break;
            }
        }
        // SEGURIDAD: el nodo es nuestro; `fue_entregado` es atómico.
        let entregado = || unsafe { (*nodo.get()).fue_entregado() };
        loop {
            planificador::preparar_bloqueo();
            if entregado() {
                planificador::anular_bloqueo();
                break;
            }
            planificador::bloquear();
        }
    }

    fn soltar(&self, marca: usize) {
        if self.palabra.compare_exchange(marca, 0, Ordering::Release, Ordering::Relaxed).is_ok() {
            return;
        }
        let llave = herencia::llave();
        let primero = self.cola.primero(&llave);
        if primero.is_null() {
            self.palabra.store(0, Ordering::Release);
            self.cola.fijar_dueno(&llave, ptr::null());
            return;
        }
        // SEGURIDAD: nodo enlazado en esta cola, vivo mientras no esté
        // entregado (su hilo duerme esperándolo).
        unsafe { self.cola.quitar(&llave, primero) };
        // SEGURIDAD: igual que arriba; ya fuera de la lista.
        let siguiente = unsafe { (*primero).hilo() };
        let quedan = self.cola.cantidad(&llave) > 0;
        self.palabra.store(siguiente as usize | if quedan { ESPERAN } else { 0 }, Ordering::Release);
        self.cola.fijar_dueno(&llave, if quedan { siguiente } else { ptr::null() });
        // SEGURIDAD: el nodo sigue vivo hasta que su hilo ve la entrega (la
        // espera no se interrumpe y el hilo no sale de ella antes).
        unsafe { (*primero).entregar() };
        planificador::despertar_crudo(siguiente);
    }
}

impl<T: Default> Default for Cerrojo<T> {
    fn default() -> Cerrojo<T> {
        Cerrojo::new(T::default())
    }
}

/// Guarda de un `Cerrojo` tomado; lo suelta al salir de alcance.
pub struct GuardaCerrojo<'a, T: ?Sized> {
    cerrojo: &'a Cerrojo<T>,
    marca: usize,
}

// SEGURIDAD: la guarda da `&T` a quien la comparte.
unsafe impl<T: ?Sized + Sync> Sync for GuardaCerrojo<'_, T> {}

impl<T: ?Sized> Deref for GuardaCerrojo<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SEGURIDAD: el cerrojo está tomado por esta guarda.
        unsafe { &*self.cerrojo.valor.get() }
    }
}

impl<T: ?Sized> DerefMut for GuardaCerrojo<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SEGURIDAD: el cerrojo está tomado por esta guarda, que es única.
        unsafe { &mut *self.cerrojo.valor.get() }
    }
}

impl<T: ?Sized> Drop for GuardaCerrojo<'_, T> {
    fn drop(&mut self) {
        self.cerrojo.soltar(self.marca);
    }
}
