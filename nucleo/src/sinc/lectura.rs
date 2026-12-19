//! `CandadoLectura<T>`: varios lectores a la vez o un solo escritor.
//!
//! Giratorio y con las interrupciones apagadas mientras se tiene, igual que
//! `Candado`. Un escritor que llega marca `ESCRITOR_ESPERA` y desde ese momento
//! no entran lectores nuevos: así un flujo continuo de lectores no deja al
//! escritor esperando para siempre.
//!
//! Consecuencia: una CPU que ya tiene el candado como lectora no debe volver a
//! pedirlo como lectora (si en medio llegó un escritor, las dos esperas se
//! bloquean). La vigilancia de 5 s lo convierte en un fallo visible.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use super::candado::SIN_DUENA;
use super::espera::Vigilancia;
use crate::cpu::percpu;
use crate::cpu::registros::{self, EstadoInterrupciones};

/// Bit de estado: un escritor tiene el candado.
const ESCRITOR: u32 = 1 << 31;
/// Bit de estado: al menos un escritor está esperando.
const ESCRITOR_ESPERA: u32 = 1 << 30;
/// Bits de estado con la cantidad de lectores dentro.
const LECTORES: u32 = ESCRITOR_ESPERA - 1;

/// Candado giratorio de lectores y escritor.
pub struct CandadoLectura<T: ?Sized> {
    estado: AtomicU32,
    /// CPU del escritor que lo tiene, o `SIN_DUENA`. Solo para diagnóstico.
    escritor: AtomicU32,
    valor: UnsafeCell<T>,
}

// SEGURIDAD: varios lectores comparten `&T` a la vez (hace falta `T: Sync`) y
// el escritor tiene `&mut T` en exclusiva, quizá en otra CPU (hace falta
// `T: Send`).
unsafe impl<T: ?Sized + Send + Sync> Sync for CandadoLectura<T> {}
// SEGURIDAD: mover el candado mueve el valor.
unsafe impl<T: ?Sized + Send> Send for CandadoLectura<T> {}

impl<T> CandadoLectura<T> {
    pub const fn new(valor: T) -> CandadoLectura<T> {
        CandadoLectura {
            estado: AtomicU32::new(0),
            escritor: AtomicU32::new(SIN_DUENA),
            valor: UnsafeCell::new(valor),
        }
    }

    pub fn into_inner(self) -> T {
        self.valor.into_inner()
    }
}

impl<T: ?Sized> CandadoLectura<T> {
    /// Entra como lector. Espera mientras haya un escritor dentro o esperando.
    pub fn leer(&self) -> GuardaLectura<'_, T> {
        let interrupciones = registros::apagar_interrupciones();
        let mut vigilancia = Vigilancia::nueva();
        loop {
            if self.intentar_entrar_lector() {
                return GuardaLectura {
                    candado: self,
                    interrupciones: Some(interrupciones),
                    _no_enviable: PhantomData,
                };
            }
            if vigilancia.vuelta() {
                crate::fallos::bloqueo_candado(self.direccion(), self.escritor.load(Ordering::Relaxed));
            }
        }
    }

    /// Entra como lector solo si se puede sin esperar.
    pub fn intentar_leer(&self) -> Option<GuardaLectura<'_, T>> {
        let interrupciones = registros::apagar_interrupciones();
        if self.intentar_entrar_lector() {
            Some(GuardaLectura { candado: self, interrupciones: Some(interrupciones), _no_enviable: PhantomData })
        } else {
            registros::restaurar_interrupciones(interrupciones);
            None
        }
    }

    /// Entra como escritor. Marca que espera para cerrarle el paso a lectores
    /// nuevos, y espera a que salgan los que están dentro.
    pub fn escribir(&self) -> GuardaEscritura<'_, T> {
        let interrupciones = registros::apagar_interrupciones();
        let mut vigilancia = Vigilancia::nueva();
        loop {
            let estado = self.estado.load(Ordering::Relaxed);
            if estado & (ESCRITOR | LECTORES) == 0 {
                // Entra y limpia la marca de espera; si hay otros escritores
                // esperando la vuelven a poner en su próxima vuelta.
                if self
                    .estado
                    .compare_exchange_weak(estado, ESCRITOR, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    self.escritor.store(percpu::id_para_candado(), Ordering::Relaxed);
                    return GuardaEscritura {
                        candado: self,
                        interrupciones: Some(interrupciones),
                        _no_enviable: PhantomData,
                    };
                }
                continue;
            }
            if estado & ESCRITOR_ESPERA == 0 {
                self.estado.fetch_or(ESCRITOR_ESPERA, Ordering::Relaxed);
            }
            if vigilancia.vuelta() {
                crate::fallos::bloqueo_candado(self.direccion(), self.escritor.load(Ordering::Relaxed));
            }
        }
    }

    /// Entra como escritor solo si el candado está completamente libre.
    pub fn intentar_escribir(&self) -> Option<GuardaEscritura<'_, T>> {
        let interrupciones = registros::apagar_interrupciones();
        let estado = self.estado.load(Ordering::Relaxed);
        if estado & (ESCRITOR | LECTORES) == 0
            && self
                .estado
                .compare_exchange(estado, ESCRITOR, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        {
            self.escritor.store(percpu::id_para_candado(), Ordering::Relaxed);
            Some(GuardaEscritura { candado: self, interrupciones: Some(interrupciones), _no_enviable: PhantomData })
        } else {
            registros::restaurar_interrupciones(interrupciones);
            None
        }
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.valor.get_mut()
    }

    /// Un intento de sumar un lector. Falla si hay escritor dentro o esperando.
    #[inline]
    fn intentar_entrar_lector(&self) -> bool {
        let estado = self.estado.load(Ordering::Relaxed);
        if estado & (ESCRITOR | ESCRITOR_ESPERA) != 0 {
            return false;
        }
        assert!(
            estado & LECTORES != LECTORES,
            "CandadoLectura: se superó la cantidad máxima de lectores simultáneos"
        );
        self.estado
            .compare_exchange_weak(estado, estado + 1, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    fn direccion(&self) -> usize {
        self as *const Self as *const () as usize
    }
}

/// Guarda de lectura: da `&T`.
#[must_use = "si la guarda no se guarda, el candado se suelta enseguida"]
pub struct GuardaLectura<'a, T: ?Sized> {
    candado: &'a CandadoLectura<T>,
    interrupciones: Option<EstadoInterrupciones>,
    _no_enviable: PhantomData<*const ()>,
}

// SEGURIDAD: compartir la guarda solo da `&T`.
unsafe impl<T: ?Sized + Sync> Sync for GuardaLectura<'_, T> {}

impl<T: ?Sized> Deref for GuardaLectura<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SEGURIDAD: mientras haya un lector dentro ningún escritor puede
        // entrar, así que nadie tiene `&mut T`.
        unsafe { &*self.candado.valor.get() }
    }
}

impl<T: ?Sized> Drop for GuardaLectura<'_, T> {
    fn drop(&mut self) {
        self.candado.estado.fetch_sub(1, Ordering::Release);
        if let Some(estado) = self.interrupciones.take() {
            registros::restaurar_interrupciones(estado);
        }
    }
}

/// Guarda de escritura: da `&mut T` en exclusiva.
#[must_use = "si la guarda no se guarda, el candado se suelta enseguida"]
pub struct GuardaEscritura<'a, T: ?Sized> {
    candado: &'a CandadoLectura<T>,
    interrupciones: Option<EstadoInterrupciones>,
    _no_enviable: PhantomData<*const ()>,
}

// SEGURIDAD: compartir la guarda solo da `&T`.
unsafe impl<T: ?Sized + Sync> Sync for GuardaEscritura<'_, T> {}

impl<T: ?Sized> Deref for GuardaEscritura<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SEGURIDAD: el escritor tiene el candado en exclusiva.
        unsafe { &*self.candado.valor.get() }
    }
}

impl<T: ?Sized> DerefMut for GuardaEscritura<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SEGURIDAD: el escritor tiene el candado en exclusiva y `&mut self`
        // impide otro préstamo a través de esta guarda.
        unsafe { &mut *self.candado.valor.get() }
    }
}

impl<T: ?Sized> Drop for GuardaEscritura<'_, T> {
    fn drop(&mut self) {
        self.candado.escritor.store(SIN_DUENA, Ordering::Relaxed);
        // Conserva `ESCRITOR_ESPERA` si otro escritor lo puso mientras tanto.
        self.candado.estado.fetch_and(!ESCRITOR, Ordering::Release);
        if let Some(estado) = self.interrupciones.take() {
            registros::restaurar_interrupciones(estado);
        }
    }
}
