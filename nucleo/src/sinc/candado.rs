//! `Candado<T>`: exclusión mutua giratoria de tickets.
//!
//! Cada CPU que quiere el candado saca un número (`siguiente`) y gira hasta
//! que el número que se atiende (`atendiendo`) sea el suyo: el orden es el de
//! llegada y ninguna CPU espera para siempre mientras las demás avanzan.
//!
//! Mientras se tiene el candado las interrupciones están apagadas en esa CPU:
//! así un manejador de interrupción que tome el mismo candado no puede
//! interrumpir a quien ya lo tiene en la misma CPU (bloqueo seguro). Al soltar
//! se restaura el estado de interrupciones que había al tomarlo, de modo que
//! los candados se pueden anidar.
//!
//! Se registra la CPU dueña para diagnosticar bloqueos: si una espera supera
//! 5 s, o si la CPU intenta tomar un candado que ella misma tiene, se llama a
//! `fallos::bloqueo_candado` con la dirección del candado y la dueña.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use super::espera::Vigilancia;
use crate::cpu::percpu;
use crate::cpu::registros::{self, EstadoInterrupciones};

/// Valor de `duena` cuando nadie tiene el candado (o la dueña no se conoce
/// porque la CPU aún no tenía su `DatosCpu`).
pub(super) const SIN_DUENA: u32 = u32::MAX;

/// Exclusión mutua giratoria de tickets que apaga las interrupciones.
pub struct Candado<T: ?Sized> {
    /// Próximo ticket a entregar.
    siguiente: AtomicU32,
    /// Ticket que tiene el candado ahora.
    atendiendo: AtomicU32,
    /// Índice de la CPU dueña, o `SIN_DUENA`. Solo para diagnóstico.
    duena: AtomicU32,
    valor: UnsafeCell<T>,
}

// SEGURIDAD: el acceso a `valor` está serializado por el protocolo de tickets:
// solo quien tiene el ticket atendido obtiene una guarda, y la guarda es la
// única vía de acceso. Por eso basta con que `T` se pueda enviar entre CPU.
unsafe impl<T: ?Sized + Send> Sync for Candado<T> {}
// SEGURIDAD: mover el candado mueve el valor; vale si `T` se puede mover.
unsafe impl<T: ?Sized + Send> Send for Candado<T> {}

impl<T> Candado<T> {
    /// Candado libre que guarda `valor`.
    pub const fn new(valor: T) -> Candado<T> {
        Candado {
            siguiente: AtomicU32::new(0),
            atendiendo: AtomicU32::new(0),
            duena: AtomicU32::new(SIN_DUENA),
            valor: UnsafeCell::new(valor),
        }
    }

    /// Devuelve el valor guardado, consumiendo el candado.
    pub fn into_inner(self) -> T {
        self.valor.into_inner()
    }
}

impl<T: ?Sized> Candado<T> {
    /// Toma el candado, girando hasta que sea su turno. Apaga las
    /// interrupciones de esta CPU hasta que la guarda se suelte.
    ///
    /// Si la espera supera 5 s, o si esta misma CPU ya tiene el candado, llama
    /// a `fallos::bloqueo_candado`, que no vuelve.
    #[inline]
    pub fn lock(&self) -> GuardaCandado<'_, T> {
        let interrupciones = registros::apagar_interrupciones();
        let ticket = self.siguiente.fetch_add(1, Ordering::Relaxed);
        if self.atendiendo.load(Ordering::Acquire) != ticket {
            self.esperar_turno(ticket);
        }
        self.duena.store(percpu::id_para_candado(), Ordering::Relaxed);
        GuardaCandado { candado: self, interrupciones: Some(interrupciones), _no_enviable: PhantomData }
    }

    /// Camino lento de `lock`: gira hasta que `atendiendo == ticket`.
    #[cold]
    fn esperar_turno(&self, ticket: u32) {
        let yo = percpu::id_para_candado();
        if yo != SIN_DUENA && self.duena.load(Ordering::Relaxed) == yo {
            // Esta CPU tiene el candado y, con las interrupciones apagadas,
            // nunca lo va a soltar mientras gira: el bloqueo es seguro.
            crate::fallos::bloqueo_candado(self.direccion(), yo);
        }
        crate::medicion::traza::registrar(
            crate::medicion::traza::categoria::CANDADOS,
            crate::medicion::traza::tipo::ESPERA_DE_CANDADO,
            self.direccion() as u64,
            0,
        );
        let desde = crate::medicion::muestreo::ahora();
        let mut vigilancia = Vigilancia::nueva();
        while self.atendiendo.load(Ordering::Acquire) != ticket {
            if vigilancia.vuelta() {
                crate::fallos::bloqueo_candado(self.direccion(), self.duena.load(Ordering::Relaxed));
            }
        }
        crate::medicion::muestreo::tras_girar(desde);
    }

    /// Toma el candado solo si está libre ahora mismo, sin esperar.
    #[inline]
    pub fn try_lock(&self) -> Option<GuardaCandado<'_, T>> {
        let interrupciones = registros::apagar_interrupciones();
        let atendido = self.atendiendo.load(Ordering::Acquire);
        // Si `siguiente == atendido` nadie lo tiene ni lo espera: sacar ese
        // ticket es tomarlo.
        match self.siguiente.compare_exchange(
            atendido,
            atendido.wrapping_add(1),
            Ordering::Acquire,
            Ordering::Relaxed,
        ) {
            Ok(_) => {
                self.duena.store(percpu::id_para_candado(), Ordering::Relaxed);
                Some(GuardaCandado {
                    candado: self,
                    interrupciones: Some(interrupciones),
                    _no_enviable: PhantomData,
                })
            }
            Err(_) => {
                registros::restaurar_interrupciones(interrupciones);
                None
            }
        }
    }

    /// Indica si alguien tiene el candado en este instante (solo diagnóstico:
    /// el resultado puede cambiar enseguida).
    pub fn esta_tomado(&self) -> bool {
        self.atendiendo.load(Ordering::Relaxed) != self.siguiente.load(Ordering::Relaxed)
    }

    /// CPU que tiene el candado, si se conoce (solo diagnóstico).
    pub fn duena(&self) -> Option<u32> {
        match self.duena.load(Ordering::Relaxed) {
            SIN_DUENA => None,
            cpu => Some(cpu),
        }
    }

    /// Deja el candado libre sin importar quién lo tenga.
    ///
    /// # Seguridad
    /// Solo para el camino de pánico, después de detener a las demás CPU: la
    /// dueña anterior no debe volver a tocar el valor nunca (está detenida o es
    /// esta misma CPU, que ya no va a volver a la sección). Quien espere un
    /// ticket anterior se queda esperando para siempre, lo que es correcto
    /// porque esas CPU también están detenidas.
    pub unsafe fn forzar_desbloqueo(&self) {
        self.duena.store(SIN_DUENA, Ordering::Relaxed);
        let siguiente = self.siguiente.load(Ordering::Relaxed);
        self.atendiendo.store(siguiente, Ordering::Release);
    }

    /// Acceso directo cuando se tiene el candado en exclusiva por `&mut`.
    pub fn get_mut(&mut self) -> &mut T {
        self.valor.get_mut()
    }

    /// Dirección del candado, para el diagnóstico de bloqueos.
    fn direccion(&self) -> usize {
        self as *const Self as *const () as usize
    }

    /// Suelta el candado. Lo llama solo la guarda.
    #[inline]
    fn soltar(&self) {
        self.duena.store(SIN_DUENA, Ordering::Relaxed);
        // Solo la dueña escribe `atendiendo`, así que leer y escribir por
        // separado no compite con nadie.
        let atendido = self.atendiendo.load(Ordering::Relaxed);
        self.atendiendo.store(atendido.wrapping_add(1), Ordering::Release);
    }
}

impl<T: Default> Default for Candado<T> {
    fn default() -> Candado<T> {
        Candado::new(T::default())
    }
}

/// Guarda de un `Candado` tomado. Al soltarse libera el candado y restaura las
/// interrupciones. No se puede enviar a otra CPU: el estado de interrupciones
/// que restaura es el de la CPU que lo tomó.
#[must_use = "si la guarda no se guarda, el candado se suelta enseguida"]
pub struct GuardaCandado<'a, T: ?Sized> {
    candado: &'a Candado<T>,
    /// Estado de interrupciones a restaurar; `None` solo durante `drop`.
    interrupciones: Option<EstadoInterrupciones>,
    _no_enviable: PhantomData<*const ()>,
}

// SEGURIDAD: compartir `&GuardaCandado` solo da `&T`; vale si `T: Sync`.
unsafe impl<T: ?Sized + Sync> Sync for GuardaCandado<'_, T> {}

impl<T: ?Sized> Deref for GuardaCandado<'_, T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        // SEGURIDAD: la guarda existe solo mientras se tiene el candado, que da
        // acceso exclusivo al valor.
        unsafe { &*self.candado.valor.get() }
    }
}

impl<T: ?Sized> DerefMut for GuardaCandado<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        // SEGURIDAD: igual que en `deref`, y `&mut self` impide otro préstamo
        // del valor a través de esta misma guarda.
        unsafe { &mut *self.candado.valor.get() }
    }
}

impl<T: ?Sized> Drop for GuardaCandado<'_, T> {
    #[inline]
    fn drop(&mut self) {
        self.candado.soltar();
        if let Some(estado) = self.interrupciones.take() {
            registros::restaurar_interrupciones(estado);
        }
    }
}
