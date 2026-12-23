//! Futex: esperar mientras una palabra de usuario tenga un valor.
//!
//! Tabla fija de 4096 cubetas con candado; cada una guarda una lista de
//! esperas (nodos en la pila de quien espera) de las claves que caen en ella.
//! Claves:
//! - **privada:** zona del espacio donde está la dirección + dirección: los
//!   procesos que comparten zona anfitriona se encuentran en ella;
//! - **compartida** (direcciones registradas con `FutexCompartido`): objeto de
//!   memoria + desplazamiento, para que procesos distintos que mapean la
//!   misma memoria se encuentren.
//!
//! La comprobación del valor se hace con el candado de la cubeta tomado (con
//! interrupciones apagadas, así que un fallo de página no se resuelve: no se
//! puede dormir con un candado). Si la lectura falla, se suelta el candado,
//! se toca la página de la forma normal (que sí puede traerla) y se repite.
//!
//! Con dueño (`FutexEsperar` con manija de hilo), el que espera dona su
//! prioridad al dueño mientras espera (ver `herencia`); `FutexDespertar` con
//! nuevo dueño pasa las donaciones de los que siguen esperando al nuevo.
//!
//! Orden de candados: cubetas (por índice) → herencia → `planif` → colas.

use alloc::sync::Arc;
use core::cell::Cell;
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use comun::llamadas::{Error, Instante, PLAZO_INFINITO};

use super::espera::{self, Interrumpible, motivo};
use super::herencia::{self, ColaConDueno, NodoHerencia};
use super::hilo::Hilo;
use super::planificador;
use crate::cpu::usuario as bajo;
use crate::llamadas::usuario;
use crate::sinc::Candado;

/// Cubetas de la tabla.
pub const CUBETAS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clave {
    Privada { zona: u64, direccion: u64 },
    Compartida { objeto: u64, desplazamiento: u64 },
}

impl Clave {
    fn cubeta(&self) -> usize {
        let (a, b) = match *self {
            Clave::Privada { zona, direccion } => (zona, direccion),
            Clave::Compartida { objeto, desplazamiento } => (objeto ^ 0x9E37_79B9_7F4A_7C15, desplazamiento),
        };
        let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.rotate_left(29);
        x ^= x >> 31;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 29;
        (x as usize) % CUBETAS
    }
}

/// Espera de un hilo (en su pila).
struct Espera {
    clave: Cell<Clave>,
    hilo: *const Hilo,
    siguiente: Cell<*const Espera>,
    anterior: Cell<*const Espera>,
    enlazada: Cell<bool>,
    /// Cubeta en la que está (cambia al mover).
    cubeta: AtomicUsize,
    /// Herencia (solo con dueño).
    con_dueno: bool,
    cola_dueno: ColaConDueno,
    nodo_dueno: core::cell::UnsafeCell<NodoHerencia>,
}

struct Cubeta {
    primero: *const Espera,
    ultimo: *const Espera,
}

// SEGURIDAD: los nodos los mantiene quietos su hilo mientras están en la
// lista; solo se tocan con el candado de la cubeta.
unsafe impl Send for Cubeta {}

impl Cubeta {
    /// # Seguridad
    /// `e` válida, no enlazada, quieta mientras lo esté.
    unsafe fn insertar(&mut self, e: *const Espera) {
        // SEGURIDAD: contrato de la función.
        let n = unsafe { &*e };
        n.siguiente.set(ptr::null());
        n.anterior.set(self.ultimo);
        if self.ultimo.is_null() {
            self.primero = e;
        } else {
            // SEGURIDAD: último nodo enlazado, vivo.
            unsafe { (*self.ultimo).siguiente.set(e) };
        }
        self.ultimo = e;
        n.enlazada.set(true);
    }

    /// # Seguridad
    /// `e` enlazada en esta cubeta.
    unsafe fn quitar(&mut self, e: *const Espera) {
        // SEGURIDAD: contrato de la función; vecinos enlazados, vivos.
        unsafe {
            let n = &*e;
            let (a, s) = (n.anterior.get(), n.siguiente.get());
            if a.is_null() {
                self.primero = s;
            } else {
                (*a).siguiente.set(s);
            }
            if s.is_null() {
                self.ultimo = a;
            } else {
                (*s).anterior.set(a);
            }
            n.siguiente.set(ptr::null());
            n.anterior.set(ptr::null());
            n.enlazada.set(false);
        }
    }
}

static TABLA: [Candado<Cubeta>; CUBETAS] =
    [const { Candado::new(Cubeta { primero: ptr::null(), ultimo: ptr::null() }) }; CUBETAS];

/// Clave de `direccion` para el proceso actual.
fn clave_de(direccion: u64) -> Result<Clave, Error> {
    if direccion % 4 != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if !bajo::rango_de_usuario(direccion, 4) {
        return Err(Error::DireccionInvalida);
    }
    let proceso = super::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
    let espacio = proceso.espacio();
    if espacio.es_futex_compartido(direccion) {
        let (objeto, desplazamiento) = espacio.clave_compartida(direccion).ok_or(Error::DireccionInvalida)?;
        return Ok(Clave::Compartida { objeto, desplazamiento });
    }
    Ok(Clave::Privada { zona: espacio.id_de_zona(direccion), direccion })
}

/// Lee la palabra con el candado de una cubeta tomado. Con interrupciones
/// apagadas, `memoria` no resuelve un fallo en memoria de usuario (no puede
/// dormir) y salta directo a la recuperación: la lectura falla y quien llama
/// suelta el candado y toca la página de la forma normal.
fn leer_sin_fallos(direccion: u64) -> Option<u32> {
    debug_assert!(!crate::cpu::registros::interrupciones_habilitadas());
    bajo::leer_u32_usuario(direccion).ok()
}

/// Registra `direccion` como futex compartido en el espacio actual.
pub fn compartir(direccion: u64) -> Result<(), Error> {
    if direccion % 4 != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if !bajo::rango_de_usuario(direccion, 4) {
        return Err(Error::DireccionInvalida);
    }
    let proceso = super::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
    proceso.espacio().registrar_futex_compartido(direccion)
}

/// Espera mientras `*direccion == esperado`, hasta `plazo`. Con `dueno`, le
/// dona la prioridad mientras espera.
pub fn esperar(direccion: u64, esperado: u32, plazo: Instante, dueno: Option<Arc<Hilo>>) -> Result<(), Error> {
    let clave = clave_de(direccion)?;
    let hilo = super::hilo_actual_crudo();
    assert!(!hilo.is_null(), "tareas: futex sin hilo actual");
    // SEGURIDAD: hilo actual.
    let h = unsafe { &*hilo };
    if let Some(d) = &dueno {
        if ptr::eq(Arc::as_ptr(d), hilo) {
            return Err(Error::EstadoIncorrecto);
        }
    }
    if espera::interrumpido(h, Interrumpible::Si) {
        return Err(Error::Interrumpido);
    }
    if plazo != PLAZO_INFINITO && plazo <= crate::reloj::monotonico() {
        return Err(Error::PlazoVencido);
    }
    let e = Espera {
        clave: Cell::new(clave),
        hilo,
        siguiente: Cell::new(ptr::null()),
        anterior: Cell::new(ptr::null()),
        enlazada: Cell::new(false),
        cubeta: AtomicUsize::new(clave.cubeta()),
        con_dueno: dueno.is_some(),
        cola_dueno: ColaConDueno::nueva(),
        nodo_dueno: core::cell::UnsafeCell::new(NodoHerencia::nuevo(hilo)),
    };
    h.motivo.store(motivo::ESPERANDO, Ordering::Release);

    // Comprobar el valor y encolarse, con la cubeta tomada.
    loop {
        let indice = clave.cubeta();
        let mut cubeta = TABLA[indice].lock();
        let Some(valor) = leer_sin_fallos(direccion) else {
            drop(cubeta);
            usuario::leer_u32(direccion)?;
            continue;
        };
        if valor != esperado {
            return Err(Error::ValorDistinto);
        }
        // SEGURIDAD: `e` vive en esta pila hasta el final de la función, que
        // antes la saca de la cubeta.
        unsafe { cubeta.insertar(&raw const e) };
        if let Some(d) = &dueno {
            let llave = herencia::llave();
            e.cola_dueno.fijar_dueno(&llave, Arc::as_ptr(d));
            // SEGURIDAD: el nodo vive en `e` (en esta pila) y se quita antes
            // de salir; su hilo es el actual.
            if let Err(error) = unsafe { e.cola_dueno.agregar(&llave, e.nodo_dueno.get()) } {
                e.cola_dueno.fijar_dueno(&llave, ptr::null());
                drop(llave);
                // SEGURIDAD: recién enlazada en esta cubeta.
                unsafe { cubeta.quitar(&raw const e) };
                return Err(error);
            }
        }
        break;
    }

    let con_plazo = plazo != PLAZO_INFINITO;
    if con_plazo {
        h.temporizador.armar(plazo, espera::HOLGURA_ESPERA_NS, espera::vencer, hilo as usize);
    }
    let resultado = loop {
        planificador::preparar_bloqueo();
        let m = h.motivo.load(Ordering::Acquire);
        if m == motivo::SENAL {
            planificador::anular_bloqueo();
            break Ok(());
        }
        if m == motivo::PLAZO {
            planificador::anular_bloqueo();
            break Err(Error::PlazoVencido);
        }
        if espera::interrumpido(h, Interrumpible::Si) {
            planificador::anular_bloqueo();
            break Err(Error::Interrumpido);
        }
        planificador::bloquear();
    };
    if con_plazo {
        h.temporizador.cancelar();
    }
    // Salir de la cubeta (que pudo cambiar por un `mover`).
    loop {
        let indice = e.cubeta.load(Ordering::Acquire);
        let mut cubeta = TABLA[indice].lock();
        if e.cubeta.load(Ordering::Acquire) != indice {
            continue;
        }
        if e.enlazada.get() {
            // SEGURIDAD: enlazada en esta cubeta (lo dice `cubeta`).
            unsafe { cubeta.quitar(&raw const e) };
        }
        if e.con_dueno {
            let llave = herencia::llave();
            // SEGURIDAD: nodo propio, enlazado (si lo está) en esta cola.
            unsafe { e.cola_dueno.quitar(&llave, e.nodo_dueno.get()) };
            e.cola_dueno.fijar_dueno(&llave, ptr::null());
        }
        break;
    }
    // Un despertar que llegó cuando ya salía por otra causa se da por usado:
    // quien despierta cuenta solo los que marcó, y el programa reintenta.
    let final_ok = h.motivo.load(Ordering::Acquire) == motivo::SENAL;
    h.motivo.store(motivo::ESPERANDO, Ordering::Release);
    if final_ok { Ok(()) } else { resultado }
}

/// Saca de `cubeta` la espera `e` y la despierta. Devuelve `true` si el
/// despertar fue el que la terminó.
///
/// # Seguridad
/// `e` enlazada en `cubeta` (cuyo candado se tiene).
unsafe fn despertar_espera(cubeta: &mut Cubeta, e: *const Espera) -> bool {
    // SEGURIDAD: contrato de la función; el hilo no sale de su espera sin
    // tomar este candado, así que `e` y su hilo siguen vivos.
    unsafe {
        cubeta.quitar(e);
        let hilo = (*e).hilo;
        let puesto = (*hilo)
            .motivo
            .compare_exchange(motivo::ESPERANDO, motivo::SENAL, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        if puesto {
            planificador::despertar_crudo(hilo);
        }
        puesto
    }
}

/// Despierta hasta `cantidad` esperas de `direccion`. Con `nuevo_dueno`, las
/// esperas con dueño que quedan donan a ese hilo. Devuelve cuántas despertó.
pub fn despertar(direccion: u64, cantidad: u64, nuevo_dueno: Option<Arc<Hilo>>) -> Result<u64, Error> {
    let clave = clave_de(direccion)?;
    let mut cubeta = TABLA[clave.cubeta()].lock();
    let mut despertadas = 0u64;
    let mut actual = cubeta.primero;
    while !actual.is_null() {
        // SEGURIDAD: nodo enlazado, vivo con el candado tomado.
        let e = unsafe { &*actual };
        let siguiente = e.siguiente.get();
        if e.clave.get() == clave {
            if despertadas < cantidad {
                // SEGURIDAD: enlazada en esta cubeta.
                if unsafe { despertar_espera(&mut cubeta, actual) } {
                    despertadas += 1;
                }
            } else if let Some(d) = &nuevo_dueno {
                if e.con_dueno {
                    let llave = herencia::llave();
                    e.cola_dueno.fijar_dueno(&llave, Arc::as_ptr(d));
                }
            }
        }
        actual = siguiente;
    }
    Ok(despertadas)
}

/// Despierta hasta `despertar` esperas de `direccion` y mueve hasta `mover`
/// de las restantes a `destino`, si `*direccion == esperado`. Devuelve
/// despertadas + movidas.
pub fn mover(direccion: u64, despertar: u64, destino: u64, mover: u64, esperado: u32) -> Result<u64, Error> {
    let origen = clave_de(direccion)?;
    let llegada = clave_de(destino)?;
    let (io, il) = (origen.cubeta(), llegada.cubeta());
    loop {
        let (mut co, mut cl) = if io == il {
            (TABLA[io].lock(), None)
        } else if io < il {
            let a = TABLA[io].lock();
            let b = TABLA[il].lock();
            (a, Some(b))
        } else {
            let b = TABLA[il].lock();
            let a = TABLA[io].lock();
            (a, Some(b))
        };
        let Some(valor) = leer_sin_fallos(direccion) else {
            drop(cl);
            drop(co);
            usuario::leer_u32(direccion)?;
            continue;
        };
        if valor != esperado {
            return Err(Error::ValorDistinto);
        }
        let mut despertadas = 0u64;
        let mut movidas = 0u64;
        let mut actual = co.primero;
        while !actual.is_null() {
            // SEGURIDAD: nodo enlazado, vivo con el candado tomado.
            let e = unsafe { &*actual };
            let siguiente = e.siguiente.get();
            if e.clave.get() == origen {
                if despertadas < despertar {
                    // SEGURIDAD: enlazada en la cubeta de origen.
                    if unsafe { despertar_espera(&mut co, actual) } {
                        despertadas += 1;
                    }
                } else if movidas < mover {
                    e.clave.set(llegada);
                    if let Some(cl) = cl.as_mut() {
                        // SEGURIDAD: enlazada en origen; queda quieta en su pila.
                        unsafe {
                            co.quitar(actual);
                            cl.insertar(actual);
                        }
                        e.cubeta.store(il, Ordering::Release);
                    }
                    movidas += 1;
                } else {
                    break;
                }
            }
            actual = siguiente;
        }
        return Ok(despertadas + movidas);
    }
}
