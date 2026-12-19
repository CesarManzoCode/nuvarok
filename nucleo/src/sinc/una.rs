//! `Una<T>`: inicialización única.
//!
//! El valor se escribe una sola vez y desde entonces solo se lee, sin candado.
//! El estado pasa de `VACIA` a `INICIANDO` (una sola CPU gana) y de ahí a
//! `LISTA`; la publicación del valor usa liberar/adquirir, así que quien ve
//! `LISTA` ve el valor completo.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU8, Ordering};

use super::espera::Vigilancia;

const VACIA: u8 = 0;
const INICIANDO: u8 = 1;
const LISTA: u8 = 2;

/// Valor de inicialización única.
pub struct Una<T> {
    estado: AtomicU8,
    valor: UnsafeCell<MaybeUninit<T>>,
}

// SEGURIDAD: después de iniciado, varias CPU leen `&T` a la vez (hace falta
// `T: Sync`); el valor lo pudo crear otra CPU (hace falta `T: Send`). Durante
// la escritura nadie lee: el estado `INICIANDO` no da acceso.
unsafe impl<T: Send + Sync> Sync for Una<T> {}
// SEGURIDAD: mover `Una` mueve el valor.
unsafe impl<T: Send> Send for Una<T> {}

impl<T> Una<T> {
    /// Sin valor todavía.
    pub const fn new() -> Una<T> {
        Una { estado: AtomicU8::new(VACIA), valor: UnsafeCell::new(MaybeUninit::uninit()) }
    }

    /// Guarda el valor si aún no había ninguno. Si ya lo había (o lo está
    /// guardando otra CPU en este momento), devuelve el valor sin usar.
    pub fn iniciar(&self, valor: T) -> Result<(), T> {
        if self
            .estado
            .compare_exchange(VACIA, INICIANDO, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(valor);
        }
        // SEGURIDAD: ganar el paso a `INICIANDO` da acceso exclusivo: nadie más
        // escribe, y nadie lee hasta ver `LISTA`.
        unsafe { (*self.valor.get()).write(valor) };
        self.estado.store(LISTA, Ordering::Release);
        Ok(())
    }

    /// El valor, iniciándolo con `crear` si hace falta. Si otra CPU lo está
    /// iniciando en este momento, espera a que termine.
    pub fn obtener_o_iniciar(&self, crear: impl FnOnce() -> T) -> &T {
        if let Some(valor) = self.intentar_obtener() {
            return valor;
        }
        if self
            .estado
            .compare_exchange(VACIA, INICIANDO, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            // SEGURIDAD: igual que en `iniciar`.
            unsafe { (*self.valor.get()).write(crear()) };
            self.estado.store(LISTA, Ordering::Release);
        } else {
            let mut vigilancia = Vigilancia::nueva();
            while self.estado.load(Ordering::Acquire) != LISTA {
                if vigilancia.vuelta() {
                    crate::fallos::bloqueo_candado(self as *const Self as usize, u32::MAX);
                }
            }
        }
        // SEGURIDAD: el estado es `LISTA` (lo puso esta CPU o se vio con
        // adquirir), así que el valor está escrito y ya no cambia.
        unsafe { (*self.valor.get()).assume_init_ref() }
    }

    /// El valor, que debe estar iniciado. Que no lo esté es un error del
    /// orden de arranque del núcleo.
    #[track_caller]
    pub fn obtener(&self) -> &T {
        match self.intentar_obtener() {
            Some(valor) => valor,
            None => panic!("Una::obtener: el valor se pidió antes de iniciarse"),
        }
    }

    /// El valor si ya está iniciado.
    #[inline]
    pub fn intentar_obtener(&self) -> Option<&T> {
        if self.estado.load(Ordering::Acquire) == LISTA {
            // SEGURIDAD: `LISTA` visto con adquirir garantiza el valor escrito,
            // y después de `LISTA` nunca se vuelve a escribir.
            Some(unsafe { (*self.valor.get()).assume_init_ref() })
        } else {
            None
        }
    }

    /// Indica si el valor ya está iniciado.
    pub fn esta_iniciada(&self) -> bool {
        self.estado.load(Ordering::Acquire) == LISTA
    }
}

impl<T> Default for Una<T> {
    fn default() -> Una<T> {
        Una::new()
    }
}

impl<T> Drop for Una<T> {
    fn drop(&mut self) {
        if *self.estado.get_mut() == LISTA {
            // SEGURIDAD: `LISTA` significa valor escrito; `&mut self` asegura
            // que nadie más lo usa, y después de esto no se vuelve a leer.
            unsafe { self.valor.get_mut().assume_init_drop() };
        }
    }
}
