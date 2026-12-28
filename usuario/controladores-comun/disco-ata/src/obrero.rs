//! Un hilo que trabaja con algo que se le presta, para que una orden larga de un
//! puerto no detenga a los demás. Mientras está prestado no lo toca nadie más.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU8, Ordering};

use biblioteca::Error;
use biblioteca::hilo::{self, HiloUnido};
use biblioteca::sinc::{Condvar, Mutex};

const PILA: usize = 256 * 1024;

pub type Trabajo<T> = Box<dyn FnOnce(&mut T) + Send>;

struct Mesa<T> {
    pedido: Option<(T, Trabajo<T>)>,
    listo: Option<T>,
    fin: bool,
}

struct Comun<T> {
    mesa: Mutex<Mesa<T>>,
    cambio: Condvar,
}

pub struct Obrero<T: Send + 'static> {
    comun: Arc<Comun<T>>,
    hilo: Option<HiloUnido>,
    prestado: bool,
}

impl<T: Send + 'static> Obrero<T> {
    /// `avisar` corre en el hilo nuevo cada vez que termina un trabajo.
    pub fn nuevo(nombre: &str, avisar: Box<dyn Fn() + Send>) -> Result<Obrero<T>, Error> {
        let comun = Arc::new(Comun { mesa: Mutex::new(Mesa { pedido: None, listo: None, fin: false }), cambio: Condvar::new() });
        let suyo = Arc::clone(&comun);
        let cuerpo = move || {
            loop {
                let mut mesa = suyo.mesa.tomar();
                let (mut valor, trabajo) = loop {
                    if let Some(p) = mesa.pedido.take() {
                        break p;
                    }
                    if mesa.fin {
                        return 0;
                    }
                    mesa = suyo.cambio.esperar(mesa);
                };
                drop(mesa);
                trabajo(&mut valor);
                suyo.mesa.tomar().listo = Some(valor);
                suyo.cambio.avisar_todos();
                avisar();
            }
        };
        let hilo = hilo::crear(nombre, PILA, Box::new(cuerpo))?;
        Ok(Obrero { comun, hilo: Some(hilo), prestado: false })
    }

    pub fn prestado(&self) -> bool {
        self.prestado
    }

    /// Presta `valor` para un trabajo; lo devuelve si todavía tiene el anterior.
    pub fn prestar(&mut self, valor: T, trabajo: Trabajo<T>) -> Result<(), T> {
        if self.prestado {
            return Err(valor);
        }
        self.comun.mesa.tomar().pedido = Some((valor, trabajo));
        self.comun.cambio.avisar_todos();
        self.prestado = true;
        Ok(())
    }

    /// Lo prestado, si ya terminó con eso.
    pub fn recoger(&mut self) -> Option<T> {
        let v = self.comun.mesa.tomar().listo.take()?;
        self.prestado = false;
        Some(v)
    }

    /// Lo prestado, esperando a que termine. `None` si no había nada prestado.
    pub fn traer(&mut self) -> Option<T> {
        if !self.prestado {
            return None;
        }
        let mut mesa = self.comun.mesa.tomar();
        loop {
            if let Some(v) = mesa.listo.take() {
                self.prestado = false;
                return Some(v);
            }
            mesa = self.comun.cambio.esperar(mesa);
        }
    }
}

/// Espera al hilo: su código no puede seguir corriendo si se descarga el módulo.
impl<T: Send + 'static> Drop for Obrero<T> {
    fn drop(&mut self) {
        drop(self.traer());
        self.comun.mesa.tomar().fin = true;
        self.comun.cambio.avisar_todos();
        if let Some(h) = self.hilo.take() {
            let _ = h.unir();
        }
    }
}

const PEDIDO: u8 = 1;
const DENTRO: u8 = 2;
const FIN: u8 = 4;

/// Con qué se le dice a otro hilo que deje la orden que está esperando. Solo vale
/// mientras espera la orden misma: la recuperación que viene después se hace
/// entera, salvo que se esté soltando el controlador.
#[derive(Clone, Default)]
pub struct Corte(Arc<AtomicU8>);

impl Corte {
    pub fn pedir(&self) {
        self.0.fetch_or(PEDIDO, Ordering::SeqCst);
    }

    /// Se suelta el controlador: que no espere nada más.
    pub fn terminar(&self) {
        self.0.fetch_or(FIN, Ordering::SeqCst);
    }

    /// Antes de prestar para otra orden.
    pub fn limpiar(&self) {
        self.0.fetch_and(!PEDIDO, Ordering::SeqCst);
    }

    /// Mientras corre `f`, un `pedir` corta.
    pub fn durante<R>(&self, f: impl FnOnce() -> R) -> R {
        self.0.fetch_or(DENTRO, Ordering::SeqCst);
        let r = f();
        self.0.fetch_and(!DENTRO, Ordering::SeqCst);
        r
    }

    pub fn corta(&self) -> bool {
        let v = self.0.load(Ordering::SeqCst);
        v & FIN != 0 || v & (PEDIDO | DENTRO) == PEDIDO | DENTRO
    }

    pub fn pedido(&self) -> bool {
        self.0.load(Ordering::SeqCst) & PEDIDO != 0
    }

    pub fn termina(&self) -> bool {
        self.0.load(Ordering::SeqCst) & FIN != 0
    }
}
