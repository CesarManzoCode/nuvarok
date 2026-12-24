//! Sincronización sobre las esperas rápidas del núcleo (futex).
//!
//! - `Mutex<T>`: exclusión mutua con tres estados (0 libre, 1 tomado, 2 tomado
//!   con esperas). Quien lo toma publica su hilo como dueño, y los que esperan
//!   se lo pasan a `FutexEsperar`, así el núcleo puede darle su prioridad al
//!   dueño (herencia de prioridad).
//! - `Condvar`: variable de condición.
//! - `Una<T>`: inicialización única.
//! - `Semaforo`: semáforo con contador.
//!
//! Todo vale también entre los procesos de un programa que comparten zona
//! anfitriona y tabla de manijas (`Proceso::crear_huesped`): el núcleo
//! identifica la dirección por su zona, la misma para todos, y la manija del
//! dueño es de la tabla común.
//!
//! Nada de este módulo reserva memoria, de modo que el asignador global puede
//! usar `Mutex`. Un manejador de avisos no debe tomar un `Mutex` que el hilo
//! interrumpido pueda tener tomado (se bloquearía a sí mismo).

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use comun::llamadas::{Error, Instante, PLAZO_INFINITO};

use crate::hilo;
use crate::llamada::{self, Bruta};
use crate::tiempo::{self, Duracion};

const LIBRE: u32 = 0;
const TOMADO: u32 = 1;
const CON_ESPERAS: u32 = 2;

/// Vueltas de espera activa antes de dormir en el núcleo.
const VUELTAS_GIRO: u32 = 100;

/// Duerme mientras `*direccion == valor`. Devuelve `Ok` si se despertó o si el
/// valor ya era otro. Cuando hay un dueño y el núcleo no lo acepta (el hilo
/// ya terminó, o el dueño se leyó antes de cambiar y con él las esperas
/// harían un círculo o una cadena demasiado larga), reintenta sin dueño.
fn dormir_en(
    direccion: &AtomicU32,
    valor: u32,
    plazo: Instante,
    dueno: Bruta,
) -> Result<(), Error> {
    let resultado = match llamada::futex_esperar(direccion, valor, plazo, dueno) {
        Err(
            Error::ManijaInvalida
            | Error::TipoIncorrecto
            | Error::SinDerechos
            | Error::EstadoIncorrecto
            | Error::SinRecursos,
        ) if dueno != 0 => llamada::futex_esperar(direccion, valor, plazo, 0),
        otro => otro,
    };
    match resultado {
        Err(Error::ValorDistinto) => Ok(()),
        otro => otro,
    }
}

/// Como `dormir_en` sin plazo, para esperas que se repiten en un bucle: un
/// aviso (`Interrumpido`) solo provoca otra vuelta y cualquier otro error es
/// una falla de la biblioteca o del núcleo que se muestra completa.
fn dormir_hasta_despertar(direccion: &AtomicU32, valor: u32, dueno: Bruta) {
    match dormir_en(direccion, valor, PLAZO_INFINITO, dueno) {
        Ok(()) | Err(Error::Interrumpido) => {}
        Err(e) => panic!(
            "falló una espera de futex sin plazo en {:#x}: {} ({:?})",
            direccion as *const AtomicU32 as usize,
            e.nombre(),
            e
        ),
    }
}

/// Despierta hasta `cantidad` hilos que duermen en la dirección.
fn despertar(direccion: &AtomicU32, cantidad: u32) {
    if let Err(e) = llamada::futex_despertar(direccion, cantidad, 0) {
        panic!(
            "falló el despertar de futex en {:#x}: {} ({:?})",
            direccion as *const AtomicU32 as usize,
            e.nombre(),
            e
        );
    }
}

// ---------------------------------------------------------------------------
// Mutex
// ---------------------------------------------------------------------------

/// Exclusión mutua sobre futex, con herencia de prioridad.
pub struct Mutex<T: ?Sized> {
    estado: AtomicU32,
    /// Manija (en este proceso) del hilo que lo tiene tomado, 0 si ninguno o si no se sabe.
    dueno: AtomicU32,
    datos: UnsafeCell<T>,
}

// SEGURIDAD: el acceso a `datos` solo se da con el mutex tomado, de a un hilo.
unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}
// SEGURIDAD: igual que `Send`: el mutex serializa todo acceso a `datos`.
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

/// Acceso exclusivo al contenido de un `Mutex`; lo suelta al salir de alcance.
pub struct GuardaMutex<'a, T: ?Sized> {
    mutex: &'a Mutex<T>,
}

// SEGURIDAD: la guarda da `&T`, que se puede compartir si `T: Sync`.
unsafe impl<T: ?Sized + Sync> Sync for GuardaMutex<'_, T> {}

impl<T> Mutex<T> {
    /// Crea un mutex libre.
    pub const fn new(valor: T) -> Mutex<T> {
        Mutex {
            estado: AtomicU32::new(LIBRE),
            dueno: AtomicU32::new(0),
            datos: UnsafeCell::new(valor),
        }
    }

    /// Consume el mutex y devuelve su contenido.
    pub fn into_inner(self) -> T {
        self.datos.into_inner()
    }
}

impl<T: ?Sized> Mutex<T> {
    /// Toma el mutex, durmiendo si está tomado.
    pub fn tomar(&self) -> GuardaMutex<'_, T> {
        if self
            .estado
            .compare_exchange(LIBRE, TOMADO, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.tomar_con_esperas();
        }
        self.dueno.store(hilo::manija_propia(), Ordering::Relaxed);
        GuardaMutex { mutex: self }
    }

    /// Toma el mutex si está libre; `None` si no.
    pub fn intentar_tomar(&self) -> Option<GuardaMutex<'_, T>> {
        if self
            .estado
            .compare_exchange(LIBRE, TOMADO, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            self.dueno.store(hilo::manija_propia(), Ordering::Relaxed);
            Some(GuardaMutex { mutex: self })
        } else {
            None
        }
    }

    /// Acceso al contenido sin tomar el mutex, porque se tiene `&mut self`.
    pub fn get_mut(&mut self) -> &mut T {
        self.datos.get_mut()
    }

    /// Espera activa corta mientras el mutex esté tomado sin esperas.
    fn girar(&self) -> u32 {
        let mut vueltas = VUELTAS_GIRO;
        loop {
            let estado = self.estado.load(Ordering::Relaxed);
            if estado != TOMADO || vueltas == 0 {
                return estado;
            }
            core::hint::spin_loop();
            vueltas -= 1;
        }
    }

    /// Camino lento de `tomar`: gira un poco y después duerme en el núcleo.
    fn tomar_con_esperas(&self) {
        let mut estado = self.girar();
        if estado == LIBRE {
            match self
                .estado
                .compare_exchange(LIBRE, TOMADO, Ordering::Acquire, Ordering::Relaxed)
            {
                Ok(_) => return,
                Err(actual) => estado = actual,
            }
        }
        loop {
            // Se marca "con esperas": el que lo suelte despertará a alguien. Si
            // estaba libre, se queda con él (en estado 2, lo que solo causa un
            // despertar de más).
            if estado != CON_ESPERAS && self.estado.swap(CON_ESPERAS, Ordering::Acquire) == LIBRE {
                return;
            }
            let dueno = self.dueno.load(Ordering::Relaxed);
            dormir_hasta_despertar(&self.estado, CON_ESPERAS, dueno);
            estado = self.girar();
        }
    }

    /// Suelta el mutex y despierta a un hilo si había esperas.
    fn soltar(&self) {
        self.dueno.store(0, Ordering::Relaxed);
        if self.estado.swap(LIBRE, Ordering::Release) == CON_ESPERAS {
            despertar(&self.estado, 1);
        }
    }
}

impl<T: Default> Default for Mutex<T> {
    fn default() -> Mutex<T> {
        Mutex::new(T::default())
    }
}

impl<T: ?Sized> Deref for GuardaMutex<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SEGURIDAD: la guarda existe solo con el mutex tomado por este hilo.
        unsafe { &*self.mutex.datos.get() }
    }
}

impl<T: ?Sized> DerefMut for GuardaMutex<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SEGURIDAD: la guarda existe solo con el mutex tomado por este hilo y
        // es la única que lo representa.
        unsafe { &mut *self.mutex.datos.get() }
    }
}

impl<T: ?Sized> Drop for GuardaMutex<'_, T> {
    fn drop(&mut self) {
        self.mutex.soltar();
    }
}

// ---------------------------------------------------------------------------
// Variable de condición
// ---------------------------------------------------------------------------

/// Variable de condición para usar con `Mutex`.
pub struct Condvar {
    secuencia: AtomicU32,
    /// Hilos que esperan o están por dormirse: sin ninguno, avisar no entra al
    /// núcleo. Si a uno lo terminan esperando queda de más, y solo se pierde
    /// ese ahorro.
    esperando: AtomicU32,
}

impl Condvar {
    pub const fn new() -> Condvar {
        Condvar {
            secuencia: AtomicU32::new(0),
            esperando: AtomicU32::new(0),
        }
    }

    /// Suelta el mutex, espera un aviso y lo vuelve a tomar. Puede despertar sin
    /// aviso: hay que volver a comprobar la condición (ver `esperar_mientras`).
    pub fn esperar<'a, T: ?Sized>(&self, guarda: GuardaMutex<'a, T>) -> GuardaMutex<'a, T> {
        let (guarda, _) = self.esperar_hasta(guarda, PLAZO_INFINITO);
        guarda
    }

    /// Como `esperar`, con un plazo absoluto del reloj monotónico. El segundo
    /// valor es `true` si venció el plazo.
    pub fn esperar_hasta<'a, T: ?Sized>(
        &self,
        guarda: GuardaMutex<'a, T>,
        plazo: Instante,
    ) -> (GuardaMutex<'a, T>, bool) {
        let mutex = guarda.mutex;
        // Primero se anota y después lee la secuencia; quien avisa lo hace al
        // revés. Así, o el aviso ve a este hilo, o este hilo lee la secuencia
        // nueva, que es la de un aviso anterior a su espera.
        self.esperando.fetch_add(1, Ordering::SeqCst);
        let secuencia = self.secuencia.load(Ordering::SeqCst);
        drop(guarda);
        let resultado = dormir_en(&self.secuencia, secuencia, plazo, 0);
        self.esperando.fetch_sub(1, Ordering::SeqCst);
        let vencido = match resultado {
            Err(Error::PlazoVencido) => true,
            // Un aviso (`Interrumpido`) cuenta como despertar sin aviso.
            Ok(()) | Err(Error::Interrumpido) => false,
            Err(e) => panic!(
                "falló la espera de una variable de condición: {} ({:?})",
                e.nombre(),
                e
            ),
        };
        (mutex.tomar(), vencido)
    }

    /// Como `esperar_hasta`, con un plazo relativo.
    pub fn esperar_durante<'a, T: ?Sized>(
        &self,
        guarda: GuardaMutex<'a, T>,
        duracion: Duracion,
    ) -> (GuardaMutex<'a, T>, bool) {
        self.esperar_hasta(guarda, tiempo::plazo_en(duracion))
    }

    /// Espera mientras `condicion` devuelva `true`.
    pub fn esperar_mientras<'a, T, F>(
        &self,
        mut guarda: GuardaMutex<'a, T>,
        mut condicion: F,
    ) -> GuardaMutex<'a, T>
    where
        F: FnMut(&mut T) -> bool,
    {
        while condicion(&mut *guarda) {
            guarda = self.esperar(guarda);
        }
        guarda
    }

    /// Despierta a un hilo que espera.
    pub fn avisar_uno(&self) {
        self.avisar(1);
    }

    /// Despierta a todos los hilos que esperan.
    pub fn avisar_todos(&self) {
        self.avisar(u32::MAX);
    }

    fn avisar(&self, cantidad: u32) {
        self.secuencia.fetch_add(1, Ordering::SeqCst);
        if self.esperando.load(Ordering::SeqCst) > 0 {
            despertar(&self.secuencia, cantidad);
        }
    }
}

impl Default for Condvar {
    fn default() -> Condvar {
        Condvar::new()
    }
}

// ---------------------------------------------------------------------------
// Inicialización única
// ---------------------------------------------------------------------------

const VACIA: u32 = 0;
const INICIANDO: u32 = 1;
const LISTA: u32 = 2;

/// Valor que se inicia una sola vez, aunque varios hilos lo intenten a la vez.
pub struct Una<T> {
    estado: AtomicU32,
    valor: UnsafeCell<MaybeUninit<T>>,
}

// SEGURIDAD: el valor se escribe una vez, antes de publicar `LISTA` con
// `Release`; después solo se lee por referencia compartida.
unsafe impl<T: Send + Sync> Sync for Una<T> {}
// SEGURIDAD: poseer una `Una` es poseer su valor.
unsafe impl<T: Send> Send for Una<T> {}

impl<T> Una<T> {
    pub const fn new() -> Una<T> {
        Una {
            estado: AtomicU32::new(VACIA),
            valor: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// El valor, si ya se inició.
    pub fn obtener(&self) -> Option<&T> {
        if self.estado.load(Ordering::Acquire) == LISTA {
            // SEGURIDAD: `LISTA` se publica con `Release` después de escribir el valor.
            Some(unsafe { (*self.valor.get()).assume_init_ref() })
        } else {
            None
        }
    }

    /// Inicia con `valor` si nadie lo hizo; si ya estaba iniciada, lo devuelve.
    pub fn iniciar(&self, valor: T) -> Result<(), T> {
        let mut valor = Some(valor);
        self.obtener_o_iniciar(|| valor.take().expect("el valor se toma una sola vez"));
        match valor {
            None => Ok(()),
            Some(sobrante) => Err(sobrante),
        }
    }

    /// El valor; si no se había iniciado, lo inicia con `crear` (que corre una
    /// sola vez, en un solo hilo; los demás esperan a que termine).
    pub fn obtener_o_iniciar(&self, crear: impl FnOnce() -> T) -> &T {
        // Lo normal es que ya esté: así los hilos no se disputan su línea de caché.
        if let Some(valor) = self.obtener() {
            return valor;
        }
        loop {
            match self.estado.compare_exchange(
                VACIA,
                INICIANDO,
                Ordering::Acquire,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    let valor = crear();
                    // SEGURIDAD: este hilo ganó `INICIANDO`: nadie más escribe ni lee todavía.
                    unsafe {
                        (*self.valor.get()).write(valor);
                    }
                    self.estado.store(LISTA, Ordering::Release);
                    despertar(&self.estado, u32::MAX);
                    break;
                }
                Err(LISTA) => break,
                Err(_) => dormir_hasta_despertar(&self.estado, INICIANDO, 0),
            }
        }
        // SEGURIDAD: el estado es `LISTA` y el valor está escrito (acquire).
        unsafe { (*self.valor.get()).assume_init_ref() }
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
            // SEGURIDAD: el valor está iniciado y, con `&mut self`, nadie más lo usa.
            unsafe { self.valor.get_mut().assume_init_drop() };
        }
    }
}

// ---------------------------------------------------------------------------
// Semáforo
// ---------------------------------------------------------------------------

/// Semáforo con contador.
pub struct Semaforo {
    permisos: AtomicU32,
    esperando: AtomicU32,
}

impl Semaforo {
    /// Crea un semáforo con `permisos` disponibles.
    pub const fn new(permisos: u32) -> Semaforo {
        Semaforo {
            permisos: AtomicU32::new(permisos),
            esperando: AtomicU32::new(0),
        }
    }

    /// Toma un permiso si hay.
    pub fn intentar_adquirir(&self) -> bool {
        let mut actual = self.permisos.load(Ordering::Relaxed);
        while actual > 0 {
            match self.permisos.compare_exchange_weak(
                actual,
                actual - 1,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(otro) => actual = otro,
            }
        }
        false
    }

    /// Toma un permiso, durmiendo hasta que haya.
    pub fn adquirir(&self) {
        while !self.adquirir_hasta(PLAZO_INFINITO) {}
    }

    /// Toma un permiso antes del plazo absoluto; `false` si venció.
    pub fn adquirir_hasta(&self, plazo: Instante) -> bool {
        loop {
            if self.intentar_adquirir() {
                return true;
            }
            self.esperando.fetch_add(1, Ordering::SeqCst);
            let resultado = dormir_en(&self.permisos, 0, plazo, 0);
            self.esperando.fetch_sub(1, Ordering::SeqCst);
            match resultado {
                Ok(()) | Err(Error::Interrumpido) => {}
                Err(Error::PlazoVencido) => return self.intentar_adquirir(),
                Err(e) => panic!("falló la espera de un semáforo: {} ({:?})", e.nombre(), e),
            }
        }
    }

    /// Como `adquirir_hasta`, con un plazo relativo.
    pub fn adquirir_durante(&self, duracion: Duracion) -> bool {
        self.adquirir_hasta(tiempo::plazo_en(duracion))
    }

    /// Devuelve un permiso.
    pub fn liberar(&self) {
        self.liberar_n(1);
    }

    /// Devuelve `cantidad` permisos.
    pub fn liberar_n(&self, cantidad: u32) {
        if cantidad == 0 {
            return;
        }
        self.permisos.fetch_add(cantidad, Ordering::SeqCst);
        if self.esperando.load(Ordering::SeqCst) > 0 {
            despertar(&self.permisos, cantidad);
        }
    }

    /// Permisos disponibles en este instante.
    pub fn disponibles(&self) -> u32 {
        self.permisos.load(Ordering::Relaxed)
    }
}
