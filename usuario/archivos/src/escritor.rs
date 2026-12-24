//! El hilo que escribe en un disco mientras el servicio sigue atendiendo.
//!
//! Tiene su propia conexión con el disco y no toca nada del servicio: recibe
//! copias de los bloques en **envíos** numerados y los escribe en el orden en que
//! llegaron; un envío puede acabar vaciando el aparato. El orden es la garantía:
//! nada de un envío llega al medio antes que el vaciado de uno anterior, así que
//! quien pone una barrera no tiene que esperarla para seguir (ver `bloques`).
//! Con un escritor, nadie más escribe ni vacía el aparato.
//!
//! - Un envío **sin prisa** se deja a medias si llega otro detrás, si el servicio
//!   está detenido esperando o, salvo con apuro, si alguien lee del aparato: lo
//!   que faltó vuelve a quien lo dio. Los demás se escriben enteros.
//! - Tras escribir, quien está leyendo tiene un turno igual de largo: un medio que
//!   hace una orden a la vez no se queda solo con las escrituras (E-306).
//! - Lo que falla se reintenta. Si sigue fallando la cola se detiene ahí, sin
//!   saltarse nada, hasta que se pida volver a intentar.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo::monotonico;
use biblioteca::{Error, Puerto, hilo};
use comun::bloques::{AparatoBloques, ErrorBloques};

/// Veces que se intenta una escritura, y la pausa entre ellas.
const INTENTOS: u32 = 3;
const ENTRE_INTENTOS_NS: u64 = 100_000_000;
/// Quien lee varias cosas seguidas pide la siguiente antes de esto.
const ENTRE_LECTURAS_NS: i64 = 10_000_000;
const VISTAZO_NS: u64 = 1_000_000;

/// Quién está leyendo del aparato: lo anotan los que leen y lo mira el escritor.
#[derive(Default)]
pub(crate) struct Uso {
    leyendo: AtomicU32,
    ultima: AtomicI64,
}

impl Uso {
    /// Corre una lectura del aparato, anotada.
    pub fn leer<T>(&self, f: impl FnOnce() -> T) -> T {
        self.leyendo.fetch_add(1, Ordering::AcqRel);
        self.ultima.store(monotonico(), Ordering::Release);
        let r = f();
        self.ultima.store(monotonico(), Ordering::Release);
        self.leyendo.fetch_sub(1, Ordering::AcqRel);
        r
    }

    /// Cuándo fue la última lectura (reloj monotónico, ns).
    pub fn ultima(&self) -> i64 {
        if self.leyendo.load(Ordering::Acquire) > 0 { monotonico() } else { self.ultima.load(Ordering::Acquire) }
    }

    fn activo(&self) -> bool {
        monotonico().saturating_sub(self.ultima()) < ENTRE_LECTURAS_NS
    }
}

/// Bloques seguidos: el primero y sus bytes.
pub(crate) type Tramo = (u64, Vec<u8>);

pub(crate) struct Envio {
    /// Mayor que el del anterior.
    pub numero: u64,
    pub tramos: Vec<Tramo>,
    pub sin_prisa: bool,
    /// Aunque vaya sin prisa, no se deja porque alguien lea.
    pub apuro: bool,
    /// Al final se vacía el aparato.
    pub vaciar: bool,
}

struct EnCola {
    envio: Envio,
    escritos: usize,
    desde: i64,
}

#[derive(Default)]
struct Cola {
    envios: VecDeque<EnCola>,
    /// Bytes por escribir.
    bytes: usize,
    /// Número y cuántos tramos se escribieron de lo que ya salió de la cola.
    hechos: Vec<(u64, usize)>,
    /// Lo primero de la cola no se pudo escribir: está detenida.
    fallo: Option<ErrorBloques>,
    fin: bool,
}

enum Paso {
    Escribir(u64, Vec<u8>),
    Vaciar,
    /// Un envío salió de la cola.
    Salio,
}

struct Comun {
    cola: Mutex<Cola>,
    /// Hay algo que hacer.
    hay: Condvar,
    /// Algo salió de la cola, o se detuvo.
    hecho: Condvar,
    /// El servicio está detenido esperando.
    esperan: AtomicBool,
    uso: Arc<Uso>,
}

impl Comun {
    /// Lo siguiente que toca, si hay algo.
    fn paso(&self, cola: &mut Cola) -> Option<Paso> {
        if cola.fallo.is_some() {
            return None;
        }
        let hay_mas = cola.envios.len() > 1;
        let e = cola.envios.front_mut()?;
        let estorba = hay_mas || self.esperan.load(Ordering::Acquire) || (!e.envio.apuro && self.uso.ultima() > e.desde);
        if !(e.envio.sin_prisa && estorba) {
            if let Some((bloque, datos)) = e.envio.tramos.get_mut(e.escritos) {
                return Some(Paso::Escribir(*bloque, core::mem::take(datos)));
            }
            if e.envio.vaciar {
                return Some(Paso::Vaciar);
            }
        }
        cola.salir();
        Some(Paso::Salio)
    }
}

impl Cola {
    fn salir(&mut self) {
        if let Some(e) = self.envios.pop_front() {
            self.bytes -= e.envio.tramos[e.escritos..].iter().map(|t| t.1.len()).sum::<usize>();
            self.hechos.push((e.envio.numero, e.escritos));
        }
    }

    fn llego(&self, numero: u64) -> bool {
        self.envios.front().is_none_or(|e| e.envio.numero > numero)
    }
}

pub(crate) struct Escritor {
    comun: Arc<Comun>,
}

impl Escritor {
    /// Al salir cada envío, o al detenerse, se encola en `puerto` un paquete con
    /// `clave`.
    pub fn nuevo(aparato: Box<dyn AparatoBloques + Send>, uso: Arc<Uso>, puerto: Arc<Puerto>, clave: u64) -> Result<Escritor, Error> {
        let comun = Arc::new(Comun {
            cola: Mutex::new(Cola::default()),
            hay: Condvar::new(),
            hecho: Condvar::new(),
            esperan: AtomicBool::new(false),
            uso,
        });
        let suyo = comun.clone();
        hilo::lanzar("archivos-escritor", move || escribir_envios(&suyo, aparato, &puerto, clave))?.desprender();
        Ok(Escritor { comun })
    }

    pub fn enviar(&self, envio: Envio) {
        let mut cola = self.comun.cola.tomar();
        cola.bytes += envio.tramos.iter().map(|t| t.1.len()).sum::<usize>();
        cola.envios.push_back(EnCola { envio, escritos: 0, desde: monotonico() });
        drop(cola);
        self.comun.hay.avisar_uno();
    }

    /// Lo que salió de la cola desde la última vez.
    pub fn hechos(&self) -> Vec<(u64, usize)> {
        core::mem::take(&mut self.comun.cola.tomar().hechos)
    }

    /// Bytes por escribir.
    pub fn bytes(&self) -> usize {
        self.comun.cola.tomar().bytes
    }

    pub fn fallo(&self) -> Option<ErrorBloques> {
        self.comun.cola.tomar().fallo
    }

    /// Si el envío `numero` y los anteriores ya salieron; con la cola detenida, por
    /// qué no.
    pub fn llego(&self, numero: u64) -> Result<bool, ErrorBloques> {
        let cola = self.comun.cola.tomar();
        match cola.fallo {
            _ if cola.llego(numero) => Ok(true),
            Some(e) => Err(e),
            None => Ok(false),
        }
    }

    /// Lo que va sin prisa y sigue en la cola se escribe entero.
    pub fn afirmar(&self) {
        for e in &mut self.comun.cola.tomar().envios {
            e.envio.sin_prisa = false;
        }
    }

    /// Si la cola está detenida, vuelve a intentar.
    pub fn reintentar(&self) {
        if self.comun.cola.tomar().fallo.take().is_some() {
            self.comun.hay.avisar_uno();
        }
    }

    /// Detiene al que llama hasta que salga el envío `numero`. Si la cola estaba
    /// detenida, se vuelve a intentar.
    pub fn esperar(&self, numero: u64) -> Result<(), ErrorBloques> {
        let mut cola = self.comun.cola.tomar();
        self.comun.esperan.store(true, Ordering::Release);
        if cola.fallo.take().is_some() {
            self.comun.hay.avisar_uno();
        }
        let r = loop {
            if cola.llego(numero) {
                break Ok(());
            }
            if let Some(e) = cola.fallo {
                break Err(e);
            }
            cola = self.comun.hecho.esperar(cola);
        };
        self.comun.esperan.store(false, Ordering::Release);
        r
    }
}

impl Drop for Escritor {
    fn drop(&mut self) {
        self.comun.cola.tomar().fin = true;
        self.comun.hay.avisar_uno();
    }
}

fn escribir_envios(comun: &Comun, mut aparato: Box<dyn AparatoBloques + Send>, puerto: &Puerto, clave: u64) -> i64 {
    let avisar = || {
        comun.hecho.avisar_todos();
        // Solo despierta al servicio; si no cabe, él vuelve a mirar por su cuenta.
        let _ = puerto.encolar_usuario(clave, [0; 4]);
    };
    let mut intentos = 0;
    loop {
        let mut cola = comun.cola.tomar();
        let paso = loop {
            if cola.fin {
                return 0;
            }
            match comun.paso(&mut cola) {
                Some(p) => break p,
                None => cola = comun.hay.esperar(cola),
            }
        };
        drop(cola);
        let empezo = monotonico();
        let (r, tramo) = match paso {
            Paso::Salio => {
                avisar();
                continue;
            }
            Paso::Escribir(bloque, datos) => (aparato.escribir(bloque, &datos), Some(datos)),
            Paso::Vaciar => (aparato.vaciar(), None),
        };
        let gasto = monotonico().saturating_sub(empezo);
        // Nadie más saca de la cola: el primero sigue siendo el mismo.
        let mut guarda = comun.cola.tomar();
        let cola = &mut *guarda;
        let Some(e) = cola.envios.front_mut() else { continue };
        let mut salio = false;
        match (r, tramo) {
            (Ok(()), Some(datos)) => {
                e.escritos += 1;
                intentos = 0;
                cola.bytes -= datos.len();
            }
            (Ok(()), None) => {
                intentos = 0;
                cola.salir();
                salio = true;
            }
            (Err(error), tramo) => {
                if let Some(datos) = tramo {
                    let escritos = e.escritos;
                    e.envio.tramos[escritos].1 = datos;
                }
                intentos += 1;
                if intentos >= INTENTOS {
                    intentos = 0;
                    cola.fallo = Some(error);
                    salio = true;
                }
            }
        }
        drop(guarda);
        if salio {
            avisar();
        } else if intentos > 0 {
            hilo::dormir_ns(ENTRE_INTENTOS_NS);
        } else {
            let hasta = monotonico().saturating_add(gasto);
            while !comun.esperan.load(Ordering::Acquire) && comun.uso.activo() && monotonico() < hasta {
                hilo::dormir_ns(VISTAZO_NS);
            }
        }
    }
}
