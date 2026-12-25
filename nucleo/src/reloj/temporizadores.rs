//! Temporizadores del núcleo, sin tic periódico.
//!
//! Cada CPU tiene una cola de temporizadores ordenada por plazo duro
//! (`plazo + holgura`) y el temporizador del APIC se programa en modo "una vez"
//! solo para el primero. Un temporizador nunca se dispara antes de su `plazo`
//! ni (salvo latencia) después de `plazo + holgura`; al despertar por el más
//! apretado se ejecutan también todos los que ya pasaron de su `plazo`, de modo
//! que los que tienen holgura se agrupan y la CPU despierta menos veces.
//!
//! La cola es un montículo de emparejamiento intrusivo: los enlaces viven
//! dentro del propio `Temporizador`, así que armar, cancelar y disparar no
//! piden memoria (nada de reservas dentro de la interrupción). Por eso el
//! dueño tiene que mantener el `Temporizador` en una dirección fija mientras
//! esté armado: dentro de un `Arc`, en una variable estática o en memoria que
//! no se mueva. Al soltarse, `Drop` lo cancela y espera si se está ejecutando
//! en otra CPU.
//!
//! Las funciones se ejecutan dentro de la interrupción del vector 0xE0, con
//! interrupciones apagadas: tienen que ser cortas, no bloquear ni reservar
//! memoria, y **no pueden liberar su propio temporizador**.

use core::mem::transmute;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use comun::llamadas::{Error, Instante, PLAZO_INFINITO};

use super::tsc;
use crate::cpu::apic;
use crate::cpu::percpu::{LineaPropia, MAX_CPUS, PorCpu, indice};
use crate::cpu::registros::sin_interrupciones;
use crate::sinc::Candado;

/// Divisor del temporizador del APIC: 1 da la mejor resolución y, a 100 MHz,
/// unos 42 s de alcance por programación (más allá se reprograma al vencer).
const DIVISOR_APIC: u8 = 1;
/// Ventanas y duración de la calibración del temporizador del APIC.
const VENTANAS_APIC: usize = 5;
const VENTANA_APIC_NS: u64 = 10_000_000;
/// Límites de sensatez para la frecuencia medida (Hz).
const FRECUENCIA_APIC_MIN: u64 = 1_000_000;
const FRECUENCIA_APIC_MAX: u64 = 8_000_000_000;
/// Máximo de funciones que ejecuta una interrupción antes de reprogramar.
const MAX_POR_INTERRUPCION: usize = 128;
/// Plazo para que una CPU espere la calibración que hace otra.
const ESPERA_CALIBRACION_NS: u64 = 1_000_000_000;

/// Valor de `cola_cpu` cuando el temporizador no está en ninguna cola.
const SIN_COLA: usize = usize::MAX;

static FRECUENCIA_APIC: AtomicU64 = AtomicU64::new(0);
static CALIBRANDO: AtomicBool = AtomicBool::new(false);

static INTERRUPCIONES: PorCpu<LineaPropia<AtomicU64>> = PorCpu([const { LineaPropia(AtomicU64::new(0)) }; MAX_CPUS]);
static DISPAROS: PorCpu<LineaPropia<AtomicU64>> = PorCpu([const { LineaPropia(AtomicU64::new(0)) }; MAX_CPUS]);

/// Temporizador del núcleo. Ver la documentación del módulo.
pub struct Temporizador {
    /// CPU en cuya cola está, o `SIN_COLA`. Solo cambia con el candado de esa
    /// cola tomado; además hace de "ficha" de propiedad de los demás campos.
    cola_cpu: AtomicUsize,
    /// CPU + 1 mientras su función se ejecuta; 0 si no.
    corriendo_en: AtomicUsize,
    plazo: AtomicI64,
    /// `plazo + holgura`: la clave del montículo.
    limite: AtomicI64,
    /// `fn(usize)` guardada como número.
    funcion: AtomicUsize,
    dato: AtomicUsize,
    // Enlaces del montículo (primer hijo, hermano siguiente, anterior o padre).
    hijo: AtomicPtr<Temporizador>,
    hermano: AtomicPtr<Temporizador>,
    previo: AtomicPtr<Temporizador>,
}

impl Default for Temporizador {
    fn default() -> Self {
        Temporizador::new()
    }
}

impl Temporizador {
    /// Un temporizador desarmado.
    pub const fn new() -> Temporizador {
        Temporizador {
            cola_cpu: AtomicUsize::new(SIN_COLA),
            corriendo_en: AtomicUsize::new(0),
            plazo: AtomicI64::new(0),
            limite: AtomicI64::new(0),
            funcion: AtomicUsize::new(0),
            dato: AtomicUsize::new(0),
            hijo: AtomicPtr::new(null_mut()),
            hermano: AtomicPtr::new(null_mut()),
            previo: AtomicPtr::new(null_mut()),
        }
    }

    /// Arma el temporizador en la cola de esta CPU: `funcion(dato)` se ejecutará
    /// en esta CPU cuando el reloj monotónico pase de `plazo` y, si hay
    /// holgura, a más tardar `holgura_ns` después. Si ya estaba armado, se
    /// rearma con los valores nuevos. Se puede llamar desde la propia función.
    pub fn armar(&self, plazo: Instante, holgura_ns: u64, funcion: fn(usize), dato: usize) {
        let holgura = i64::try_from(holgura_ns).unwrap_or(i64::MAX);
        let limite = plazo.saturating_add(holgura);
        loop {
            // Si estaba armado, se saca primero de su cola (que puede ser otra).
            self.retirar();
            let candado = COLAS.actual();
            let mut cola = candado.lock();
            // Tomar la ficha: si otra CPU lo armó entre medias, se vuelve a empezar.
            if self
                .cola_cpu
                .compare_exchange(SIN_COLA, indice(), Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            self.plazo.store(plazo, Ordering::Relaxed);
            self.limite.store(limite, Ordering::Relaxed);
            self.funcion.store(funcion as usize, Ordering::Relaxed);
            self.dato.store(dato, Ordering::Relaxed);
            cola.insertar(self);
            reprogramar(&mut cola);
            return;
        }
    }

    /// Cancela el temporizador. Devuelve `true` si estaba armado y no llegó a
    /// ejecutarse. Si su función se está ejecutando en otra CPU, espera a que
    /// termine (no la llames con un candado que esa función necesite). Desde
    /// la propia función no espera.
    pub fn cancelar(&self) -> bool {
        let yo = indice();
        let mut cancelado = false;
        loop {
            cancelado |= self.retirar();
            let corriendo = self.corriendo_en.load(Ordering::Acquire);
            if corriendo == 0 || corriendo - 1 == yo {
                return cancelado;
            }
            while self.corriendo_en.load(Ordering::Acquire) == corriendo {
                core::hint::spin_loop();
            }
        }
    }

    /// `true` si está esperando en una cola.
    pub fn armado(&self) -> bool {
        self.cola_cpu.load(Ordering::Acquire) != SIN_COLA
    }

    /// Lo saca de la cola donde esté, si está en alguna. Devuelve `true` si lo sacó.
    fn retirar(&self) -> bool {
        loop {
            let cpu = self.cola_cpu.load(Ordering::Acquire);
            if cpu == SIN_COLA {
                return false;
            }
            // `cola_cpu` solo guarda el índice de una CPU o `SIN_COLA`.
            let Some(candado) = COLAS.de(cpu) else {
                panic!("temporizadores: un temporizador dice estar en la cola de la CPU {}, que no existe", cpu);
            };
            let mut cola = candado.lock();
            if self.cola_cpu.load(Ordering::Acquire) != cpu {
                // Se disparó o se movió mientras esperábamos el candado.
                continue;
            }
            cola.quitar(self as *const Temporizador as *mut Temporizador);
            self.cola_cpu.store(SIN_COLA, Ordering::Release);
            if cpu == indice() {
                reprogramar(&mut cola);
            }
            return true;
        }
    }
}

impl Drop for Temporizador {
    fn drop(&mut self) {
        self.cancelar();
    }
}

// --- Cola (montículo de emparejamiento intrusivo) ---------------------------------------

// Alineada: cada CPU usa la suya a cada rato y no comparte línea con otra.
#[repr(align(64))]
struct Cola {
    raiz: AtomicPtr<Temporizador>,
    /// Plazo duro para el que está programado el APIC de esta CPU (el APIC
    /// dispara a más tardar entonces); `PLAZO_INFINITO` si está detenido.
    programado_para: Instante,
}

static COLAS: PorCpu<Candado<Cola>> = PorCpu([const { Candado::new(Cola::NUEVA) }; MAX_CPUS]);

/// Referencia a un temporizador que está en una cola.
fn nodo(p: *mut Temporizador) -> &'static Temporizador {
    assert!(!p.is_null(), "temporizadores: enlace nulo dentro de la cola");
    // SEGURIDAD: solo se llama con punteros leídos de enlaces de una cola, con
    // su candado tomado. Un temporizador en la cola no se puede liberar: `Drop`
    // lo cancela antes y `retirar` lo saca bajo ese mismo candado.
    unsafe { &*p }
}

fn nulo() -> *mut Temporizador {
    null_mut()
}

/// Une dos montículos (raíces) y devuelve la raíz del resultado.
fn unir(a: *mut Temporizador, b: *mut Temporizador) -> *mut Temporizador {
    if a.is_null() {
        return b;
    }
    if b.is_null() {
        return a;
    }
    let (menor, mayor) = if nodo(b).limite.load(Ordering::Relaxed) < nodo(a).limite.load(Ordering::Relaxed) {
        (b, a)
    } else {
        (a, b)
    };
    let padre = nodo(menor);
    let hijo = nodo(mayor);
    let primer_hijo = padre.hijo.load(Ordering::Relaxed);
    hijo.hermano.store(primer_hijo, Ordering::Relaxed);
    if !primer_hijo.is_null() {
        nodo(primer_hijo).previo.store(mayor, Ordering::Relaxed);
    }
    hijo.previo.store(menor, Ordering::Relaxed);
    padre.hijo.store(mayor, Ordering::Relaxed);
    padre.hermano.store(nulo(), Ordering::Relaxed);
    padre.previo.store(nulo(), Ordering::Relaxed);
    menor
}

/// Une la lista de hermanos que empieza en `primero` en un solo montículo, en
/// dos pasadas (pares de izquierda a derecha, luego de derecha a izquierda).
fn unir_pares(primero: *mut Temporizador) -> *mut Temporizador {
    let mut pila = nulo();
    let mut actual = primero;
    while !actual.is_null() {
        let a = actual;
        let b = nodo(a).hermano.load(Ordering::Relaxed);
        let siguiente = if b.is_null() { nulo() } else { nodo(b).hermano.load(Ordering::Relaxed) };
        nodo(a).hermano.store(nulo(), Ordering::Relaxed);
        nodo(a).previo.store(nulo(), Ordering::Relaxed);
        let unido = if b.is_null() {
            a
        } else {
            nodo(b).hermano.store(nulo(), Ordering::Relaxed);
            nodo(b).previo.store(nulo(), Ordering::Relaxed);
            unir(a, b)
        };
        // La pila reutiliza el enlace de hermano de las raíces parciales.
        nodo(unido).hermano.store(pila, Ordering::Relaxed);
        pila = unido;
        actual = siguiente;
    }
    let mut resultado = nulo();
    while !pila.is_null() {
        let n = pila;
        pila = nodo(n).hermano.load(Ordering::Relaxed);
        nodo(n).hermano.store(nulo(), Ordering::Relaxed);
        resultado = unir(resultado, n);
    }
    if !resultado.is_null() {
        nodo(resultado).hermano.store(nulo(), Ordering::Relaxed);
        nodo(resultado).previo.store(nulo(), Ordering::Relaxed);
    }
    resultado
}

impl Cola {
    const NUEVA: Cola = Cola {
        raiz: AtomicPtr::new(null_mut()),
        programado_para: PLAZO_INFINITO,
    };

    fn insertar(&mut self, t: &Temporizador) {
        let p = t as *const Temporizador as *mut Temporizador;
        t.hijo.store(nulo(), Ordering::Relaxed);
        t.hermano.store(nulo(), Ordering::Relaxed);
        t.previo.store(nulo(), Ordering::Relaxed);
        let raiz = unir(self.raiz.load(Ordering::Relaxed), p);
        self.raiz.store(raiz, Ordering::Relaxed);
    }

    /// Quita un temporizador que está en esta cola.
    fn quitar(&mut self, p: *mut Temporizador) {
        let n = nodo(p);
        if self.raiz.load(Ordering::Relaxed) == p {
            let hijos = n.hijo.swap(nulo(), Ordering::Relaxed);
            let nueva = unir_pares(hijos);
            self.raiz.store(nueva, Ordering::Relaxed);
        } else {
            // Cortar el nodo de la lista de hijos de su padre.
            let previo = n.previo.load(Ordering::Relaxed);
            let siguiente = n.hermano.load(Ordering::Relaxed);
            assert!(!previo.is_null(), "temporizadores: nodo del montículo sin padre ni hermano");
            let anterior = nodo(previo);
            if anterior.hijo.load(Ordering::Relaxed) == p {
                anterior.hijo.store(siguiente, Ordering::Relaxed);
            } else {
                anterior.hermano.store(siguiente, Ordering::Relaxed);
            }
            if !siguiente.is_null() {
                nodo(siguiente).previo.store(previo, Ordering::Relaxed);
            }
            // Sus hijos vuelven al montículo.
            let hijos = n.hijo.swap(nulo(), Ordering::Relaxed);
            let sub = unir_pares(hijos);
            let raiz = unir(self.raiz.load(Ordering::Relaxed), sub);
            self.raiz.store(raiz, Ordering::Relaxed);
        }
        n.hijo.store(nulo(), Ordering::Relaxed);
        n.hermano.store(nulo(), Ordering::Relaxed);
        n.previo.store(nulo(), Ordering::Relaxed);
    }

    /// Saca el primero si su `plazo` ya pasó, lo marca como "ejecutándose en
    /// `cpu`" y devuelve (función, dato, puntero).
    fn extraer_vencido(&mut self, ahora: Instante, cpu: usize) -> Option<(usize, usize, *mut Temporizador)> {
        let raiz = self.raiz.load(Ordering::Relaxed);
        if raiz.is_null() {
            return None;
        }
        let t = nodo(raiz);
        if t.plazo.load(Ordering::Relaxed) > ahora {
            return None;
        }
        self.quitar(raiz);
        let funcion = t.funcion.load(Ordering::Relaxed);
        let dato = t.dato.load(Ordering::Relaxed);
        // Primero "ejecutándose" y después "fuera de la cola": quien vea la
        // segunda ve también la primera (ver `cancelar`).
        t.corriendo_en.store(cpu + 1, Ordering::Release);
        t.cola_cpu.store(SIN_COLA, Ordering::Release);
        Some((funcion, dato, raiz))
    }
}

// --- Programación del APIC ------------------------------------------------------------------

/// Nanosegundos a cuentas del APIC, redondeado hacia arriba y entre 1 y `u32::MAX`.
fn ns_a_cuentas(ns: i64, frecuencia: u64) -> u32 {
    if ns <= 0 {
        return 1;
    }
    let cuentas = (ns as u128 * u128::from(frecuencia)).div_ceil(1_000_000_000);
    u32::try_from(cuentas).unwrap_or(u32::MAX).max(1)
}

/// Deja el APIC de esta CPU programado para el plazo duro del primero de la
/// cola. Solo se reprograma si hace falta adelantarlo: un disparo de más es
/// inofensivo (la interrupción vuelve a programar) y ahorra escrituras.
fn reprogramar(cola: &mut Cola) {
    let frecuencia = FRECUENCIA_APIC.load(Ordering::Relaxed);
    if frecuencia == 0 {
        // Antes de calibrar no se toca el APIC; `iniciar_cpu` reprograma.
        return;
    }
    let raiz = cola.raiz.load(Ordering::Relaxed);
    let limite = if raiz.is_null() {
        PLAZO_INFINITO
    } else {
        nodo(raiz).limite.load(Ordering::Relaxed)
    };
    if limite == PLAZO_INFINITO {
        if cola.programado_para != PLAZO_INFINITO {
            apic::temporizador_detener();
            cola.programado_para = PLAZO_INFINITO;
        }
        return;
    }
    if limite >= cola.programado_para {
        return;
    }
    let ahora = super::monotonico();
    apic::temporizador_una_vez(ns_a_cuentas(limite.saturating_sub(ahora), frecuencia));
    cola.programado_para = limite;
}

/// Atiende el vector 0xE0 del APIC: ejecuta los temporizadores vencidos de
/// esta CPU con el candado suelto y reprograma el APIC para el siguiente.
/// No hace EOI: eso es del despacho de interrupciones.
pub fn interrupcion() {
    let yo = indice();
    INTERRUPCIONES.actual().fetch_add(1, Ordering::Relaxed);
    let candado = COLAS.actual();
    let mut ejecutados = 0usize;
    loop {
        let vencido = {
            let mut cola = candado.lock();
            // El disparo del APIC ya ocurrió: está detenido.
            cola.programado_para = PLAZO_INFINITO;
            let ahora = super::monotonico();
            let vencido = if ejecutados < MAX_POR_INTERRUPCION {
                cola.extraer_vencido(ahora, yo)
            } else {
                None
            };
            if vencido.is_none() {
                reprogramar(&mut cola);
                return;
            }
            vencido
        };
        let Some((funcion, dato, temporizador)) = vencido else {
            return;
        };
        // SEGURIDAD: `funcion` salió de un `fn(usize)` guardado por `armar`
        // (distinto de 0, porque un temporizador solo está en la cola tras armarse).
        let funcion: fn(usize) = unsafe { transmute::<usize, fn(usize)>(funcion) };
        funcion(dato);
        DISPAROS.actual().fetch_add(1, Ordering::Relaxed);
        ejecutados += 1;
        // Último acceso al temporizador: a partir de aquí su dueño puede liberarlo.
        nodo(temporizador).corriendo_en.store(0, Ordering::Release);
    }
}

/// Plazo duro del primer temporizador de esta CPU, para calcular cuánto puede
/// dormir antes de que haya que despertar. `None` si no hay ninguno.
pub fn proximo_limite() -> Option<Instante> {
    let cola = COLAS.actual().lock();
    let raiz = cola.raiz.load(Ordering::Relaxed);
    if raiz.is_null() {
        None
    } else {
        Some(nodo(raiz).limite.load(Ordering::Relaxed))
    }
}

/// El temporizador del APIC de esta CPU estuvo detenido (reposo hondo sin ARAT):
/// se programa de nuevo aunque ya se creyera puesto. Con interrupciones apagadas.
pub(super) fn reprogramar_tras_detenerse() {
    let mut cola = COLAS.actual().lock();
    cola.programado_para = PLAZO_INFINITO;
    reprogramar(&mut cola);
}

/// Cuántas interrupciones del temporizador atendió la CPU `cpu`.
pub fn interrupciones_atendidas(cpu: usize) -> u64 {
    INTERRUPCIONES.de(cpu).map_or(0, |cuenta| cuenta.load(Ordering::Relaxed))
}

/// Cuántos temporizadores se dispararon en la CPU `cpu`.
pub fn disparos(cpu: usize) -> u64 {
    DISPAROS.de(cpu).map_or(0, |cuenta| cuenta.load(Ordering::Relaxed))
}

/// Cuántos temporizadores se dispararon en total.
pub fn disparos_total() -> u64 {
    (0..MAX_CPUS).map(disparos).sum()
}

// --- Calibración e inicio por CPU ---------------------------------------------------------------------

/// Frecuencia del temporizador del APIC en Hz con el divisor en uso (0 hasta calibrar).
pub fn frecuencia_apic() -> u64 {
    FRECUENCIA_APIC.load(Ordering::Acquire)
}

/// (TSC antes, cuenta actual del APIC, TSC después).
fn muestra_apic() -> (u64, u32, u64) {
    let antes = tsc::leer();
    let cuenta = apic::temporizador_cuenta_actual();
    let despues = tsc::leer();
    (antes, cuenta, despues)
}

fn medir_ventana_apic(frecuencia_tsc: u64, ciclos: u64) -> Result<u64, Error> {
    sin_interrupciones(|| {
        apic::temporizador_detener();
        apic::temporizador_divisor(DIVISOR_APIC);
        apic::temporizador_una_vez(u32::MAX);
        let (a0, c0, b0) = muestra_apic();
        let limite = b0.saturating_add(ciclos);
        let (a1, c1, b1) = loop {
            let m = muestra_apic();
            if m.2 >= limite {
                break m;
            }
            if m.2.wrapping_sub(a0) > ciclos.saturating_mul(100) {
                apic::temporizador_detener();
                return Err(Error::Hardware);
            }
            core::hint::spin_loop();
        };
        apic::temporizador_detener();
        // La cuenta baja; con 10 ms y 32 bits no puede haber dado la vuelta.
        if c1 >= c0 {
            return Err(Error::Hardware);
        }
        let t0 = (u128::from(a0) + u128::from(b0)) / 2;
        let t1 = (u128::from(a1) + u128::from(b1)) / 2;
        if t1 <= t0 {
            return Err(Error::Hardware);
        }
        let hz = u128::from(c0 - c1) * u128::from(frecuencia_tsc) / (t1 - t0);
        u64::try_from(hz).map_err(|_| Error::Hardware)
    })
}

/// Mide la frecuencia del temporizador del APIC contra el TSC (mediana de varias ventanas).
fn calibrar_apic() -> Result<(), Error> {
    let frecuencia_tsc = tsc::frecuencia_tsc();
    if frecuencia_tsc == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    let ciclos = tsc::ns_a_tsc(VENTANA_APIC_NS);
    let mut medidas = [0u64; VENTANAS_APIC];
    for medida in medidas.iter_mut() {
        *medida = medir_ventana_apic(frecuencia_tsc, ciclos)?;
    }
    medidas.sort_unstable();
    let mediana = medidas[VENTANAS_APIC / 2];
    if !(FRECUENCIA_APIC_MIN..=FRECUENCIA_APIC_MAX).contains(&mediana) {
        crate::error!("APIC: frecuencia del temporizador absurda: {} Hz", mediana);
        return Err(Error::Hardware);
    }
    FRECUENCIA_APIC.store(mediana, Ordering::Release);
    crate::info!(
        "APIC: temporizador a {} Hz con divisor {} (de {} a {} Hz entre ventanas)",
        mediana,
        DIVISOR_APIC,
        medidas[0],
        medidas[VENTANAS_APIC - 1]
    );
    Ok(())
}

/// Prepara el temporizador del APIC de esta CPU: la primera CPU que llega
/// calibra su frecuencia; las demás esperan ese valor y lo reutilizan (es el
/// mismo reloj de referencia para todas). Después programa el APIC para los
/// temporizadores que ya estén armados en esta CPU.
pub(super) fn iniciar_cpu() -> Result<(), Error> {
    if FRECUENCIA_APIC.load(Ordering::Acquire) == 0 {
        if CALIBRANDO
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if let Err(e) = calibrar_apic() {
                CALIBRANDO.store(false, Ordering::Release);
                return Err(e);
            }
        } else {
            let plazo = tsc::ns_a_tsc(ESPERA_CALIBRACION_NS);
            let inicio = tsc::leer();
            while FRECUENCIA_APIC.load(Ordering::Acquire) == 0 {
                if tsc::leer().wrapping_sub(inicio) > plazo {
                    return Err(Error::PlazoVencido);
                }
                core::hint::spin_loop();
            }
        }
    }
    apic::temporizador_divisor(DIVISOR_APIC);
    let mut cola = COLAS.actual().lock();
    // El APIC de esta CPU está parado: se fuerza la reprogramación.
    cola.programado_para = PLAZO_INFINITO;
    reprogramar(&mut cola);
    Ok(())
}
