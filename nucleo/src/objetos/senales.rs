//! Señales de un objeto y sus observadores.
//!
//! Cada objeto tiene un estado de 32 bits (`comun::llamadas::senales`) y una
//! lista intrusiva de observadores: los nodos viven en quien observa (la pila
//! de un hilo que espera, o una `EsperaAsincrona` dentro de un `Arc`), así que
//! agregar o quitar un observador y avisarle nunca pide memoria. Eso permite
//! cambiar señales desde una interrupción (un temporizador que vence, una
//! interrupción vinculada a un puerto).
//!
//! Hay dos clases de observador:
//! - **Despertar:** un hilo que espera en una `ColaEspera` propia
//!   (`ObjetoEsperar`, `ObjetoEsperarVarios`, `PuertoEsperar`, `CanalLlamar`…).
//!   Al cambiar el estado se despierta la cola si alguna señal pedida quedó
//!   activa; la condición la vuelve a evaluar la propia espera bajo el candado
//!   de su cola, así que ningún cambio se pierde.
//! - **Asíncrona:** una `EsperaAsincrona` de un puerto, que decide según su
//!   modo (una vez, nivel, borde, actividad) si encola su paquete.
//!
//! Todos los cambios de estado se hacen con el candado de la lista tomado, en
//! el orden en que llegan: las transiciones que ve cada observador son
//! exactas. La lectura del estado no toma candado.
//!
//! La misma estructura guarda la cuenta de manijas abiertas del objeto (ver
//! `objetos`), porque todo objeto tiene sus señales.
//!
//! Orden de candados: lista de señales → (cola de espera de un hilo |
//! candado interno de un puerto → señales de ese puerto → …). Los puertos
//! anidados forman un grafo sin ciclos (lo comprueba `Puerto` al registrar).

use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, Instante};

use super::puerto::EsperaAsincrona;
use crate::sinc::Candado;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Máximo de objetos en una espera múltiple (`ObjetoEsperarVarios`).
pub const MAX_ESPERA_VARIOS: usize = 64;

/// Esperas múltiples de hasta este tamaño no piden memoria: sus observadores
/// van en la pila.
const OBSERVADORES_EN_PILA: usize = 8;

/// Señales de un objeto. Ver la documentación del módulo.
pub struct Senales {
    estado: AtomicU32,
    /// Manijas abiertas del objeto (en tablas o en vuelo).
    manijas: AtomicU64,
    lista: Candado<Lista>,
}

/// Lista doble de observadores registrados.
struct Lista {
    primero: *mut Observador,
}

// SEGURIDAD: la lista solo guarda punteros a observadores que quien los
// registró mantiene vivos y quietos hasta quitarlos (contrato de
// `agregar_observador`); se recorre y se modifica solo con el candado tomado.
unsafe impl Send for Lista {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Accion {
    /// `destino` es una `ColaEspera`.
    Despertar,
    /// `destino` es una `EsperaAsincrona`.
    Asincrona,
}

/// Nodo de la lista de observadores de unas `Senales`.
///
/// Mientras está registrado no se puede mover ni liberar: quien lo registra
/// lo quita con `quitar_observador` antes.
pub struct Observador {
    siguiente: AtomicPtr<Observador>,
    anterior: AtomicPtr<Observador>,
    /// Señales en las que está registrado, o nulo.
    dueno: AtomicPtr<Senales>,
    destino: AtomicPtr<()>,
    mascara: u32,
    accion: Accion,
}

impl Observador {
    /// Observador que despierta `cola` cuando alguna señal de `mascara` está activa.
    pub fn para_cola(mascara: u32, cola: &ColaEspera) -> Observador {
        Observador {
            siguiente: AtomicPtr::new(ptr::null_mut()),
            anterior: AtomicPtr::new(ptr::null_mut()),
            dueno: AtomicPtr::new(ptr::null_mut()),
            destino: AtomicPtr::new(ptr::from_ref(cola).cast_mut().cast()),
            mascara,
            accion: Accion::Despertar,
        }
    }

    /// Observador de una espera asíncrona; su destino se fija con
    /// `fijar_espera` antes de registrarlo.
    pub(super) fn para_espera(mascara: u32) -> Observador {
        Observador {
            siguiente: AtomicPtr::new(ptr::null_mut()),
            anterior: AtomicPtr::new(ptr::null_mut()),
            dueno: AtomicPtr::new(ptr::null_mut()),
            destino: AtomicPtr::new(ptr::null_mut()),
            mascara,
            accion: Accion::Asincrona,
        }
    }

    /// Fija la espera asíncrona a la que pertenece este observador.
    pub(super) fn fijar_espera(&self, espera: *const EsperaAsincrona) {
        assert!(
            self.accion == Accion::Asincrona && self.dueno.load(Ordering::Acquire).is_null(),
            "senales: destino de un observador fijado fuera de lugar"
        );
        self.destino.store(espera.cast_mut().cast(), Ordering::Release);
    }

    /// Señales que observa.
    pub fn mascara(&self) -> u32 {
        self.mascara
    }

    /// Indica si está registrado en alguna lista.
    pub fn registrado(&self) -> bool {
        !self.dueno.load(Ordering::Acquire).is_null()
    }
}

impl Lista {
    fn insertar(&mut self, observador: &Observador) {
        let nodo = ptr::from_ref(observador).cast_mut();
        observador.anterior.store(ptr::null_mut(), Ordering::Relaxed);
        observador.siguiente.store(self.primero, Ordering::Relaxed);
        if !self.primero.is_null() {
            // SEGURIDAD: los nodos de la lista están vivos mientras están
            // registrados y solo se tocan con el candado de la lista, que se tiene.
            unsafe { (*self.primero).anterior.store(nodo, Ordering::Relaxed) };
        }
        self.primero = nodo;
    }

    fn quitar(&mut self, observador: &Observador) {
        let anterior = observador.anterior.load(Ordering::Relaxed);
        let siguiente = observador.siguiente.load(Ordering::Relaxed);
        if anterior.is_null() {
            self.primero = siguiente;
        } else {
            // SEGURIDAD: como en `insertar`.
            unsafe { (*anterior).siguiente.store(siguiente, Ordering::Relaxed) };
        }
        if !siguiente.is_null() {
            // SEGURIDAD: como en `insertar`.
            unsafe { (*siguiente).anterior.store(anterior, Ordering::Relaxed) };
        }
        observador.anterior.store(ptr::null_mut(), Ordering::Relaxed);
        observador.siguiente.store(ptr::null_mut(), Ordering::Relaxed);
        observador.dueno.store(ptr::null_mut(), Ordering::Release);
    }

    /// Avisa a todos los observadores de un cambio. Quita los que lo piden.
    fn notificar(&mut self, anterior: u32, nuevo: u32, activadas: u32) {
        let mut actual = self.primero;
        while !actual.is_null() {
            // SEGURIDAD: nodo registrado, vivo mientras está en la lista; el
            // candado de la lista está tomado.
            let observador = unsafe { &*actual };
            let siguiente = observador.siguiente.load(Ordering::Relaxed);
            if avisar(observador, anterior, nuevo, activadas) {
                self.quitar(observador);
            }
            actual = siguiente;
        }
    }
}

/// Avisa a un observador. Devuelve `true` si hay que quitarlo de la lista.
fn avisar(observador: &Observador, anterior: u32, nuevo: u32, activadas: u32) -> bool {
    let destino = observador.destino.load(Ordering::Acquire);
    match observador.accion {
        Accion::Despertar => {
            if nuevo & observador.mascara != 0 {
                // SEGURIDAD: la cola vive mientras el observador está
                // registrado (contrato de `agregar_observador`).
                let cola = unsafe { &*destino.cast::<ColaEspera>().cast_const() };
                cola.despertar_todos();
            }
            false
        }
        Accion::Asincrona => {
            assert!(!destino.is_null(), "senales: espera asíncrona registrada sin destino");
            // SEGURIDAD: la espera vive dentro de un `Arc` que el puerto
            // mantiene mientras el observador está registrado.
            let espera = unsafe { &*destino.cast::<EsperaAsincrona>().cast_const() };
            espera.notificar(anterior, nuevo, activadas)
        }
    }
}

impl Senales {
    /// Señales con el estado inicial dado, sin observadores ni manijas.
    pub const fn new(iniciales: u32) -> Senales {
        Senales {
            estado: AtomicU32::new(iniciales),
            manijas: AtomicU64::new(0),
            lista: Candado::new(Lista { primero: ptr::null_mut() }),
        }
    }

    /// Estado actual.
    #[inline]
    pub fn estado(&self) -> u32 {
        self.estado.load(Ordering::Acquire)
    }

    /// Limpia `limpiar` y después pone `poner`. Las señales de `poner` cuentan
    /// como activadas aunque ya estuvieran activas (actividad).
    pub fn cambiar(&self, limpiar: u32, poner: u32) {
        if limpiar == 0 && poner == 0 {
            return;
        }
        let mut lista = self.lista.lock();
        let anterior = self.estado.load(Ordering::Relaxed);
        let nuevo = (anterior & !limpiar) | poner;
        self.estado.store(nuevo, Ordering::Release);
        if !lista.primero.is_null() {
            lista.notificar(anterior, nuevo, poner);
        }
    }

    /// Activa señales (con actividad aunque ya estuvieran activas).
    #[inline]
    pub fn activar(&self, bits: u32) {
        self.cambiar(0, bits);
    }

    /// Limpia señales.
    #[inline]
    pub fn limpiar(&self, bits: u32) {
        if self.estado() & bits != 0 {
            self.cambiar(bits, 0);
        }
    }

    /// Actividad sin cambio de estado: solo la ven las esperas asíncronas en
    /// modo `ACTIVIDAD`.
    pub fn pulsar(&self, bits: u32) {
        if bits == 0 {
            return;
        }
        let mut lista = self.lista.lock();
        if !lista.primero.is_null() {
            let estado = self.estado.load(Ordering::Relaxed);
            lista.notificar(estado, estado, bits);
        }
    }

    /// Espera a que alguna señal de `mascara` esté activa o a que venza
    /// `plazo`. Interrumpible por avisos. Devuelve el estado observado.
    pub fn esperar(&self, mascara: u32, plazo: Instante) -> Result<u32, Error> {
        self.esperar_modo(mascara, plazo, Interrumpible::Si)
    }

    /// Como `esperar`, con el modo de interrupción dado.
    pub fn esperar_modo(&self, mascara: u32, plazo: Instante, modo: Interrumpible) -> Result<u32, Error> {
        esperar_varios(&[self], &[mascara], plazo, modo)?;
        Ok(self.estado())
    }

    /// Registra un observador y devuelve el estado en el momento de
    /// registrarlo. Una espera asíncrona recibe enseguida ese estado como si
    /// sus señales acabaran de activarse (encola su paquete si alguna señal
    /// pedida ya está activa, en cualquier modo).
    ///
    /// # Seguridad
    /// `observador` no se mueve ni se libera hasta que se lo quite con
    /// `quitar_observador` de estas mismas señales (o hasta que una espera
    /// asíncrona de modo `UNA_VEZ` se quite sola al cumplirse), y su destino
    /// vive al menos lo mismo.
    pub unsafe fn agregar_observador(&self, observador: &Observador) -> u32 {
        let mut lista = self.lista.lock();
        assert!(
            observador.dueno.load(Ordering::Acquire).is_null(),
            "senales: observador registrado dos veces"
        );
        observador.dueno.store(ptr::from_ref(self).cast_mut(), Ordering::Release);
        lista.insertar(observador);
        let estado = self.estado.load(Ordering::Relaxed);
        if observador.accion == Accion::Asincrona
            && estado & observador.mascara != 0
            && avisar(observador, 0, estado, estado)
        {
            lista.quitar(observador);
        }
        estado
    }

    /// Quita un observador. Devuelve `false` si ya no estaba registrado (por
    /// ejemplo, una espera de modo `UNA_VEZ` que ya se cumplió). Cuando
    /// vuelve, ningún aviso a ese observador está en curso.
    pub fn quitar_observador(&self, observador: &Observador) -> bool {
        let mut lista = self.lista.lock();
        let dueno = observador.dueno.load(Ordering::Acquire);
        if dueno.is_null() {
            return false;
        }
        assert!(
            ptr::eq(dueno, self),
            "senales: se quitó un observador de unas señales en las que no estaba"
        );
        lista.quitar(observador);
        true
    }

    /// Llama a `f` con cada espera asíncrona registrada (para comprobar el
    /// anidamiento de puertos). `f` no puede tocar estas señales.
    pub(super) fn recorrer_asincronos(&self, f: &mut dyn FnMut(&EsperaAsincrona)) {
        let lista = self.lista.lock();
        let mut actual = lista.primero;
        while !actual.is_null() {
            // SEGURIDAD: nodo registrado con el candado tomado.
            let observador = unsafe { &*actual };
            if observador.accion == Accion::Asincrona {
                let destino = observador.destino.load(Ordering::Acquire);
                // SEGURIDAD: como en `avisar`.
                f(unsafe { &*destino.cast::<EsperaAsincrona>().cast_const() });
            }
            actual = observador.siguiente.load(Ordering::Relaxed);
        }
    }

    /// Suma una manija abierta.
    pub(crate) fn sumar_manija(&self) {
        self.manijas.fetch_add(1, Ordering::AcqRel);
    }

    /// Resta una manija abierta. Devuelve `true` si era la última.
    pub(crate) fn restar_manija(&self) -> bool {
        let previas = self.manijas.fetch_sub(1, Ordering::AcqRel);
        assert!(previas > 0, "senales: se cerró una manija de un objeto sin manijas abiertas");
        previas == 1
    }

    /// Manijas abiertas en este momento (diagnóstico).
    pub fn manijas_abiertas(&self) -> u64 {
        self.manijas.load(Ordering::Acquire)
    }
}

impl Drop for Senales {
    fn drop(&mut self) {
        assert!(
            self.lista.get_mut().primero.is_null(),
            "senales: se liberó un objeto con observadores registrados"
        );
    }
}

/// Índice de la primera señal satisfecha.
fn primera_satisfecha(senales: &[&Senales], mascaras: &[u32]) -> Option<usize> {
    senales
        .iter()
        .zip(mascaras)
        .position(|(s, &mascara)| s.estado() & mascara != 0)
}

/// Espera a que alguna de `senales[i]` tenga activa alguna señal de
/// `mascaras[i]`, o a que venza `plazo`. Devuelve el índice de la primera
/// satisfecha. Hasta `OBSERVADORES_EN_PILA` objetos no pide memoria.
pub fn esperar_varios(
    senales: &[&Senales],
    mascaras: &[u32],
    plazo: Instante,
    modo: Interrumpible,
) -> Result<usize, Error> {
    assert!(
        senales.len() == mascaras.len(),
        "senales: espera múltiple con listas de distinto largo"
    );
    let cantidad = senales.len();
    if cantidad == 0 || cantidad > MAX_ESPERA_VARIOS {
        return Err(Error::ArgumentoInvalido);
    }
    if let Some(indice) = primera_satisfecha(senales, mascaras) {
        return Ok(indice);
    }

    let cola = ColaEspera::nueva();
    let en_pila: [Observador; OBSERVADORES_EN_PILA] = core::array::from_fn(|i| {
        Observador::para_cola(mascaras.get(i).copied().unwrap_or(0), &cola)
    });
    let mut en_monton: Vec<Observador> = Vec::new();
    let observadores: &[Observador] = if cantidad <= OBSERVADORES_EN_PILA {
        &en_pila[..cantidad]
    } else {
        en_monton.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
        for &mascara in mascaras {
            en_monton.push(Observador::para_cola(mascara, &cola));
        }
        &en_monton
    };

    for (s, observador) in senales.iter().zip(observadores) {
        // SEGURIDAD: los observadores y la cola viven en este marco de pila
        // (o en `en_monton`, que no se toca) hasta quitarlos abajo.
        unsafe { s.agregar_observador(observador) };
    }
    let resultado = loop {
        match cola.esperar_mientras(|| primera_satisfecha(senales, mascaras).is_none(), plazo, modo) {
            Err(error) => break Err(error),
            Ok(()) => {
                if let Some(indice) = primera_satisfecha(senales, mascaras) {
                    break Ok(indice);
                }
            }
        }
    };
    for (s, observador) in senales.iter().zip(observadores) {
        s.quitar_observador(observador);
    }
    resultado
}
