//! Herencia de prioridad (I-010, sección 9).
//!
//! Una `ColaConDueno` es una lista de hilos que esperan a que un hilo dueño
//! suelte algo (un `Cerrojo` o un futex con dueño). Mientras esperan, el
//! dueño corre con la mayor prioridad efectiva entre los que esperan en todas
//! sus colas (si es mayor que la propia): la donación. Si el dueño a su vez
//! espera en otra cola con dueño, la donación sigue por la cadena, hasta 64
//! eslabones.
//!
//! Todo esto va bajo un único candado global, `HERENCIA`, que se toma antes
//! que los candados de planificación de los hilos y que las colas de listos.
//! Al encolarse se recorre la cadena desde el dueño: si vuelve al que espera
//! es un ciclo (`EstadoIncorrecto`) y si pasa de 64 eslabones,
//! `SinRecursos`; en ambos casos no se encola.
//!
//! Los que esperan en la banda justa donan su peso (no su plazo: los plazos
//! virtuales de colas de CPU distintas no se comparan).

use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::Error;

use super::hilo::Hilo;
use super::prioridad::Prioridad;
use crate::sinc::{Candado, GuardaCandado};

/// Eslabones máximos de una cadena de herencia.
pub const PROFUNDIDAD_MAXIMA: usize = 64;

static HERENCIA: Candado<()> = Candado::new(());

/// Prueba de que se tiene el candado global de herencia.
pub(crate) struct Llave {
    _guarda: GuardaCandado<'static, ()>,
}

/// Toma el candado global de herencia.
pub(crate) fn llave() -> Llave {
    Llave { _guarda: HERENCIA.lock() }
}

/// Lo que guarda cada hilo sobre la herencia (solo con la llave).
pub(super) struct EstadoHerencia {
    /// Cola con dueño en la que espera, o nula.
    esperando_en: *const ColaConDueno,
    /// Su nodo en esa cola.
    nodo: *mut NodoHerencia,
    /// Primera de las colas de las que es dueño (lista enlazada por
    /// `Interior::siguiente_poseida`).
    poseidas: *const ColaConDueno,
    /// El hilo está muriendo: ya no puede ser dueño de nada.
    retirado: bool,
}

impl EstadoHerencia {
    pub(super) const fn nuevo() -> EstadoHerencia {
        EstadoHerencia { esperando_en: ptr::null(), nodo: ptr::null_mut(), poseidas: ptr::null(), retirado: false }
    }
}

/// Nodo de un hilo que espera en una cola con dueño. Vive en la pila del
/// que espera y no se mueve mientras está enlazado.
pub(crate) struct NodoHerencia {
    hilo: *const Hilo,
    siguiente: *mut NodoHerencia,
    anterior: *mut NodoHerencia,
    prioridad: Prioridad,
    enlazado: bool,
    /// Lo que espera ya le fue entregado (lo usa `Cerrojo`).
    entregado: AtomicBool,
}

impl NodoHerencia {
    pub(crate) const fn nuevo(hilo: *const Hilo) -> NodoHerencia {
        NodoHerencia {
            hilo,
            siguiente: ptr::null_mut(),
            anterior: ptr::null_mut(),
            prioridad: Prioridad::MINIMA,
            enlazado: false,
            entregado: AtomicBool::new(false),
        }
    }

    /// Marca el nodo como entregado (con la llave, antes de despertar).
    pub(crate) fn entregar(&self) {
        self.entregado.store(true, Ordering::Release);
    }

    pub(crate) fn fue_entregado(&self) -> bool {
        self.entregado.load(Ordering::Acquire)
    }

    pub(crate) fn hilo(&self) -> *const Hilo {
        self.hilo
    }

    pub(crate) fn enlazado(&self, _llave: &Llave) -> bool {
        self.enlazado
    }
}

struct Interior {
    dueno: *const Hilo,
    primero: *mut NodoHerencia,
    ultimo: *mut NodoHerencia,
    cantidad: usize,
    siguiente_poseida: *const ColaConDueno,
    anterior_poseida: *const ColaConDueno,
}

/// Cola de espera con dueño para la herencia de prioridad.
pub(crate) struct ColaConDueno {
    interior: UnsafeCell<Interior>,
}

// SEGURIDAD: el interior solo se toca con la llave de herencia (todas las
// funciones la piden), y los punteros que guarda son nodos que sus hilos
// mantienen quietos mientras están enlazados e hilos vivos.
unsafe impl Sync for ColaConDueno {}
// SEGURIDAD: igual que arriba.
unsafe impl Send for ColaConDueno {}

impl ColaConDueno {
    pub(crate) const fn nueva() -> ColaConDueno {
        ColaConDueno {
            interior: UnsafeCell::new(Interior {
                dueno: ptr::null(),
                primero: ptr::null_mut(),
                ultimo: ptr::null_mut(),
                cantidad: 0,
                siguiente_poseida: ptr::null(),
                anterior_poseida: ptr::null(),
            }),
        }
    }

    #[allow(clippy::mut_from_ref)]
    fn int(&self, _llave: &Llave) -> &mut Interior {
        // SEGURIDAD: con la llave nadie más toca el interior, y quien llama
        // no guarda dos referencias a la vez (cada función la pide de nuevo).
        unsafe { &mut *self.interior.get() }
    }

    pub(crate) fn dueno(&self, llave: &Llave) -> *const Hilo {
        self.int(llave).dueno
    }

    pub(crate) fn primero(&self, llave: &Llave) -> *mut NodoHerencia {
        self.int(llave).primero
    }

    pub(crate) fn cantidad(&self, llave: &Llave) -> usize {
        self.int(llave).cantidad
    }

    /// Cambia el dueño (nulo = sin dueño) y rehace las donaciones del dueño
    /// viejo y del nuevo.
    pub(crate) fn fijar_dueno(&self, llave: &Llave, nuevo: *const Hilo) {
        // Un hilo que está muriendo ya no recibe colas (no las soltaría).
        // SEGURIDAD: quien fija el dueño lo sostiene vivo; con la llave.
        let nuevo = if !nuevo.is_null() && unsafe { (*(*nuevo).herencia()).retirado } { ptr::null() } else { nuevo };
        let viejo = self.int(llave).dueno;
        if viejo == nuevo {
            return;
        }
        if !viejo.is_null() {
            self.desligar_de_dueno(llave, viejo);
        }
        self.int(llave).dueno = nuevo;
        if !nuevo.is_null() {
            // SEGURIDAD: el dueño es un hilo vivo (quien lo fija lo sostiene)
            // y su estado de herencia se toca con la llave.
            let est = unsafe { &mut *(*nuevo).herencia() };
            let interior = self.int(llave);
            interior.anterior_poseida = ptr::null();
            interior.siguiente_poseida = est.poseidas;
            if !est.poseidas.is_null() {
                // SEGURIDAD: cola enlazada en la lista del dueño, viva
                // mientras esté enlazada (se desliga al soltarse).
                unsafe { (*(*est.poseidas).interior.get()).anterior_poseida = ptr::from_ref(self) };
            }
            est.poseidas = ptr::from_ref(self);
        }
        propagar(llave, viejo);
        propagar(llave, nuevo);
    }

    fn desligar_de_dueno(&self, llave: &Llave, dueno: *const Hilo) {
        let (anterior, siguiente) = {
            let i = self.int(llave);
            (i.anterior_poseida, i.siguiente_poseida)
        };
        // SEGURIDAD: dueño vivo, colas vecinas enlazadas (vivas); con la llave.
        unsafe {
            let est = &mut *(*dueno).herencia();
            if anterior.is_null() {
                est.poseidas = siguiente;
            } else {
                (*(*anterior).interior.get()).siguiente_poseida = siguiente;
            }
            if !siguiente.is_null() {
                (*(*siguiente).interior.get()).anterior_poseida = anterior;
            }
        }
        let i = self.int(llave);
        i.anterior_poseida = ptr::null();
        i.siguiente_poseida = ptr::null();
    }

    /// Encola el hilo de `nodo` (el actual) y dona su prioridad a la cadena.
    ///
    /// # Seguridad
    /// `nodo` es válido, no está enlazado y no se mueve hasta sacarlo con
    /// `quitar`; su hilo es el actual.
    pub(crate) unsafe fn agregar(&self, llave: &Llave, nodo: *mut NodoHerencia) -> Result<(), Error> {
        // SEGURIDAD: contrato de la función.
        let hilo = unsafe { (*nodo).hilo };
        // Ciclos y largo de la cadena.
        let mut eslabon = self.int(llave).dueno;
        let mut profundidad = 0usize;
        while !eslabon.is_null() {
            if eslabon == hilo {
                return Err(Error::EstadoIncorrecto);
            }
            profundidad += 1;
            if profundidad > PROFUNDIDAD_MAXIMA {
                return Err(Error::SinRecursos);
            }
            // SEGURIDAD: hilos de la cadena vivos (esperan con su nodo
            // enlazado); su estado se lee con la llave.
            let cola = unsafe { (*(*eslabon).herencia()).esperando_en };
            if cola.is_null() {
                break;
            }
            // SEGURIDAD: cola en la que espera un hilo vivo.
            eslabon = unsafe { (*cola).int(llave).dueno };
        }
        // SEGURIDAD: contrato de la función; hilo actual vivo.
        unsafe {
            (*nodo).prioridad = (*hilo).prioridad();
            self.insertar_ordenado(llave, nodo);
            let est = &mut *(*hilo).herencia();
            est.esperando_en = ptr::from_ref(self);
            est.nodo = nodo;
        }
        propagar(llave, self.int(llave).dueno);
        Ok(())
    }

    /// Saca un nodo (si está) y rehace la donación al dueño.
    ///
    /// # Seguridad
    /// `nodo` es válido; si está enlazado, lo está en esta cola.
    pub(crate) unsafe fn quitar(&self, llave: &Llave, nodo: *mut NodoHerencia) {
        // SEGURIDAD: contrato de la función.
        unsafe {
            if !(*nodo).enlazado {
                return;
            }
            self.desenlazar(llave, nodo);
            let est = &mut *(*(*nodo).hilo).herencia();
            if est.nodo == nodo {
                est.esperando_en = ptr::null();
                est.nodo = ptr::null_mut();
            }
        }
        propagar(llave, self.int(llave).dueno);
    }

    /// # Seguridad
    /// `nodo` válido y no enlazado.
    unsafe fn insertar_ordenado(&self, llave: &Llave, nodo: *mut NodoHerencia) {
        let i = self.int(llave);
        // SEGURIDAD: nodos de esta lista vivos; contrato de la función.
        unsafe {
            let prioridad = (*nodo).prioridad;
            let mut despues = i.ultimo;
            while !despues.is_null() && (*despues).prioridad < prioridad {
                despues = (*despues).anterior;
            }
            let antes_de = if despues.is_null() { i.primero } else { (*despues).siguiente };
            (*nodo).anterior = despues;
            (*nodo).siguiente = antes_de;
            if despues.is_null() {
                i.primero = nodo;
            } else {
                (*despues).siguiente = nodo;
            }
            if antes_de.is_null() {
                i.ultimo = nodo;
            } else {
                (*antes_de).anterior = nodo;
            }
            (*nodo).enlazado = true;
        }
        i.cantidad += 1;
    }

    /// # Seguridad
    /// `nodo` enlazado en esta cola.
    unsafe fn desenlazar(&self, llave: &Llave, nodo: *mut NodoHerencia) {
        let i = self.int(llave);
        // SEGURIDAD: contrato de la función.
        unsafe {
            let (a, s) = ((*nodo).anterior, (*nodo).siguiente);
            if a.is_null() {
                i.primero = s;
            } else {
                (*a).siguiente = s;
            }
            if s.is_null() {
                i.ultimo = a;
            } else {
                (*s).anterior = a;
            }
            (*nodo).siguiente = ptr::null_mut();
            (*nodo).anterior = ptr::null_mut();
            (*nodo).enlazado = false;
        }
        i.cantidad -= 1;
    }

    /// Mayor prioridad de los que esperan.
    fn mayor(&self, llave: &Llave) -> Option<Prioridad> {
        let primero = self.int(llave).primero;
        // SEGURIDAD: nodo enlazado, vivo.
        (!primero.is_null()).then(|| unsafe { (*primero).prioridad })
    }
}

impl Drop for ColaConDueno {
    fn drop(&mut self) {
        let interior = self.interior.get_mut();
        assert!(interior.primero.is_null(), "tareas: se soltó una cola con dueño con hilos esperando");
        if !interior.dueno.is_null() {
            let llave = llave();
            let dueno = self.int(&llave).dueno;
            self.desligar_de_dueno(&llave, dueno);
            self.int(&llave).dueno = ptr::null();
            propagar(&llave, dueno);
        }
    }
}

/// Donación que le corresponde a `hilo`: la mayor prioridad de los que
/// esperan en sus colas.
fn donacion(llave: &Llave, hilo: *const Hilo) -> Option<Prioridad> {
    // SEGURIDAD: hilo vivo; con la llave.
    let mut cola = unsafe { (*(*hilo).herencia()).poseidas };
    let mut mayor: Option<Prioridad> = None;
    while !cola.is_null() {
        // SEGURIDAD: colas enlazadas en la lista del dueño, vivas.
        let c = unsafe { &*cola };
        if let Some(p) = c.mayor(llave) {
            mayor = Some(mayor.map_or(p, |m| m.max(p)));
        }
        cola = c.int(llave).siguiente_poseida;
    }
    mayor
}

/// Rehace la donación de `hilo` y, si su prioridad efectiva cambió, la de
/// la cadena hacia adelante.
fn propagar(llave: &Llave, mut hilo: *const Hilo) {
    for _ in 0..=PROFUNDIDAD_MAXIMA {
        if hilo.is_null() {
            return;
        }
        let donada = donacion(llave, hilo);
        // SEGURIDAD: hilo vivo (dueño de una cola o en espera).
        let h = unsafe { &*hilo };
        if !super::planificador::fijar_donada(h, donada) {
            return;
        }
        if !reubicar(llave, h) {
            return;
        }
        // SEGURIDAD: con la llave.
        let cola = unsafe { (*h.herencia()).esperando_en };
        // SEGURIDAD: cola en la que espera un hilo vivo.
        hilo = unsafe { (*cola).int(llave).dueno };
    }
}

/// Reordena el nodo de `hilo` en la cola en la que espera según su prioridad
/// efectiva actual. Devuelve `false` si no espera en ninguna.
fn reubicar(llave: &Llave, hilo: &Hilo) -> bool {
    // SEGURIDAD: con la llave.
    let est = unsafe { &*hilo.herencia() };
    if est.esperando_en.is_null() {
        return false;
    }
    // SEGURIDAD: cola y nodo vivos mientras el hilo espera enlazado.
    unsafe {
        let cola = &*est.esperando_en;
        let nodo = est.nodo;
        cola.desenlazar(llave, nodo);
        (*nodo).prioridad = hilo.prioridad();
        cola.insertar_ordenado(llave, nodo);
    }
    true
}

/// La prioridad efectiva de `hilo` cambió (por sus parámetros propios):
/// rehace su lugar en la cola en que espera y la cadena.
pub(super) fn prioridad_cambiada(llave: &Llave, hilo: &Hilo) {
    if reubicar(llave, hilo) {
        // SEGURIDAD: con la llave.
        let cola = unsafe { (*hilo.herencia()).esperando_en };
        // SEGURIDAD: cola en la que espera un hilo vivo.
        let dueno = unsafe { (*cola).int(llave).dueno };
        propagar(llave, dueno);
    }
}

/// El hilo muere: deja de ser dueño de todas sus colas (los que esperan
/// siguen esperando, sin donar a nadie).
pub(super) fn soltar_todo(hilo: &Hilo) {
    let llave = llave();
    // SEGURIDAD: con la llave.
    unsafe { (*hilo.herencia()).retirado = true };
    loop {
        // SEGURIDAD: con la llave.
        let cola = unsafe { (*hilo.herencia()).poseidas };
        if cola.is_null() {
            break;
        }
        // SEGURIDAD: cola enlazada, viva.
        unsafe { (*cola).fijar_dueno(&llave, ptr::null()) };
    }
    super::planificador::fijar_donada(hilo, None);
}
