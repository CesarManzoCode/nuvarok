//! Lo que un programa anota en la grabación de mediciones (formatos en
//! `comun::medicion`). Apagada, cada función cuesta una lectura de memoria: el
//! núcleo dice en la página de tiempo qué grabación hay en curso, así que se
//! enciende y se apaga con el programa andando.
//!
//! `Canal` mide aquí, para todos los servicios, cuánto pasa entre leer una
//! petición y contestarla.

use alloc::format;
use core::fmt::Debug;
use core::ptr::read_volatile;
use core::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

pub use comun::medicion::{Cuadro, dibujar, nota, parte, pasaba, pintado, reparto, vuelta};
use comun::medicion::{BYTES_FILA, MAX_NOTA, OPERACIONES, SERVICIOS};

use crate::compartido::estaticos;
use crate::sinc::Mutex;
use crate::{hilo, llamada, tiempo};
use crate::tiempo::monotonico;

/// Letras que se guardan del nombre de un servicio.
const NOMBRE: usize = 31;

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    /// La grabación en la que ya se dijeron los nombres de los servicios.
    dichos: AtomicU32,
    /// Largo y letras del nombre de cada servicio, por su lugar en `hilos`.
    nombres: Mutex<[(u8, [u8; NOMBRE]); SERVICIOS]>,
    /// Las peticiones sin contestar. Si dos caen en el mismo lugar, la primera
    /// se queda sin medir.
    abiertas: [Abierta; 256],
    atendidas: Tabla<{ OPERACIONES * SERVICIOS }>,
    /// Los hilos que dijeron qué servicio son; el lugar 0 es de los demás.
    hilos: [AtomicU64; SERVICIOS],
    /// Cuándo toca anotar otra vez los contadores de cada servicio.
    proximos: [AtomicI64; SERVICIOS],
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios {
            dichos: AtomicU32::new(0),
            nombres: Mutex::new([(0, [0; NOMBRE]); SERVICIOS]),
            abiertas: [const { Abierta { cual: AtomicU64::new(0), desde: AtomicI64::new(0), operacion: AtomicU32::new(0) } }; 256],
            atendidas: Tabla::nueva(nota::SERVICIO),
            hilos: [const { AtomicU64::new(0) }; SERVICIOS],
            proximos: [const { AtomicI64::new(0) }; SERVICIOS],
        }
    }
}

#[inline(always)]
fn propios() -> &'static Propios {
    &estaticos().medir
}

/// Cada cuánto manda una tabla lo que junta, como mucho.
const CADA_NS: i64 = 100_000_000;

/// El número de la grabación en curso, 0 si no hay. Lo que se dice una sola vez se
/// vuelve a decir cuando cambia.
#[inline]
pub fn sesion() -> u32 {
    // SEGURIDAD: la página vive todo el proceso; el campo es un entero alineado que
    // solo escribe el núcleo.
    tiempo::pagina().map_or(0, |p| unsafe { read_volatile(&raw const p.medicion) })
}

/// Si se está grabando.
#[inline]
pub fn activa() -> bool {
    sesion() != 0
}

/// El reloj si se está grabando, o 0: con qué empezar a contar.
#[inline]
pub fn ahora() -> i64 {
    if activa() { monotonico() } else { 0 }
}

/// Lo que pasó desde `desde` (de `ahora`), o `None` si no se está grabando.
#[inline]
pub fn desde(desde: i64) -> Option<u64> {
    (desde != 0).then(|| u64::try_from(monotonico() - desde).unwrap_or(0))
}

/// Anota; lo que pase de `MAX_NOTA` bytes no va.
pub fn anotar(clave: u32, valor: u64, bytes: &[u8]) {
    if activa() {
        // Una nota que no entra no cambia nada de lo que hace el programa.
        let _ = llamada::medicion_anotar(clave, valor, &bytes[..bytes.len().min(MAX_NOTA)]);
    }
}

/// Un momento del uso (`nota::HITO`).
pub fn hito(cual: &str) {
    anotar(nota::HITO, 0, cual.as_bytes());
}

/// Anota cada número de `valores`, que se escribe con el `Debug` derivado
/// (`Nombre { campo: 1, … }`), como `prefijo.campo`.
pub fn contadores(prefijo: &str, valores: &dyn Debug) {
    if !activa() {
        return;
    }
    let texto = format!("{:?}", valores);
    for campo in texto.split(['{', '}', ',']) {
        let Some((nombre, valor)) = campo.split_once(':') else { continue };
        if let Ok(valor) = valor.trim().parse::<u64>() {
            anotar(nota::CONTADOR, valor, format!("{}.{}", prefijo, nombre.trim()).as_bytes());
        }
    }
}

struct Fila {
    veces: AtomicU32,
    total: AtomicU64,
    maximo: AtomicU64,
}

/// Cuántas veces y cuánto tarda cada una de `N` cosas. Manda lo que junta cada
/// `CADA_NS` como mucho, desde el que suma.
pub struct Tabla<const N: usize> {
    clave: u32,
    filas: [Fila; N],
    proximo: AtomicI64,
}

impl<const N: usize> Tabla<N> {
    pub const fn nueva(clave: u32) -> Tabla<N> {
        Tabla {
            clave,
            filas: [const { Fila { veces: AtomicU32::new(0), total: AtomicU64::new(0), maximo: AtomicU64::new(0) } }; N],
            proximo: AtomicI64::new(0),
        }
    }

    /// Lo que no tiene lugar propio va en el último.
    pub fn sumar(&self, lugar: usize, ns: u64) {
        if !activa() {
            return;
        }
        let Some(fila) = self.filas.get(lugar.min(N.wrapping_sub(1))) else { return };
        fila.veces.fetch_add(1, Ordering::Relaxed);
        fila.total.fetch_add(ns, Ordering::Relaxed);
        fila.maximo.fetch_max(ns, Ordering::Relaxed);
        let ahora = monotonico();
        let proximo = self.proximo.load(Ordering::Relaxed);
        if ahora >= proximo && self.proximo.compare_exchange(proximo, ahora + CADA_NS, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.mandar();
        }
    }

    fn mandar(&self) {
        let mut bytes = [0u8; MAX_NOTA];
        let mut largo = 0;
        for (lugar, fila) in self.filas.iter().enumerate() {
            let veces = fila.veces.swap(0, Ordering::Relaxed);
            if veces == 0 {
                continue;
            }
            if largo + BYTES_FILA > MAX_NOTA {
                anotar(self.clave, 0, &bytes[..largo]);
                largo = 0;
            }
            let b = &mut bytes[largo..largo + BYTES_FILA];
            b[..2].copy_from_slice(&(lugar as u16).to_le_bytes());
            b[2..6].copy_from_slice(&veces.to_le_bytes());
            b[6..14].copy_from_slice(&fila.total.swap(0, Ordering::Relaxed).to_le_bytes());
            b[14..22].copy_from_slice(&fila.maximo.swap(0, Ordering::Relaxed).to_le_bytes());
            largo += BYTES_FILA;
        }
        if largo != 0 {
            anotar(self.clave, 0, &bytes[..largo]);
        }
    }
}

// --- Peticiones de los servicios --------------------------------------------------

/// Una petición leída y sin contestar.
struct Abierta {
    /// Manija del canal e identificador; 0 = libre.
    cual: AtomicU64,
    desde: AtomicI64,
    operacion: AtomicU32,
}

/// Este hilo atiende el servicio `nombre`, junto con otros en el mismo proceso:
/// lo suyo se cuenta aparte.
pub fn servicio(nombre: &str) {
    let Ok(id) = hilo::id() else { return };
    let letras = &nombre.as_bytes()[..nombre.len().min(NOMBRE)];
    let mut nombres = propios().nombres.tomar();
    for (n, h) in propios().hilos.iter().enumerate().skip(1) {
        if h.compare_exchange(0, id, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            nombres[n].0 = letras.len() as u8;
            nombres[n].1[..letras.len()].copy_from_slice(letras);
            anotar(nota::SERVICIO_NOMBRE, n as u64, letras);
            return;
        }
    }
}

/// En cada grabación nueva, dice otra vez cómo se llaman los servicios.
fn decir_nombres() {
    let sesion = sesion();
    if sesion == 0 || propios().dichos.swap(sesion, Ordering::Relaxed) == sesion {
        return;
    }
    for (n, (largo, letras)) in propios().nombres.tomar().iter().enumerate().filter(|(_, x)| x.0 != 0) {
        anotar(nota::SERVICIO_NOMBRE, n as u64, &letras[..usize::from(*largo)]);
    }
}

fn servicio_de_este_hilo() -> usize {
    if propios().hilos[1].load(Ordering::Relaxed) == 0 {
        return 0;
    }
    let id = hilo::id().unwrap_or(0);
    propios().hilos.iter().skip(1).position(|h| id != 0 && h.load(Ordering::Relaxed) == id).map_or(0, |n| n + 1)
}

fn lugar(canal: u32, id: u32) -> (u64, &'static Abierta) {
    let cual = u64::from(canal) << 32 | u64::from(id);
    let mezcla = cual.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56;
    (cual, &propios().abiertas[mezcla as usize])
}

/// Se leyó una petición.
pub(crate) fn peticion(canal: u32, id: u32, operacion: u32) {
    let (cual, a) = lugar(canal, id);
    a.desde.store(monotonico(), Ordering::Relaxed);
    a.operacion.store(operacion, Ordering::Relaxed);
    a.cual.store(cual, Ordering::Release);
}

/// Se va a contestar.
pub(crate) fn respuesta(canal: u32, id: u32) {
    if !activa() {
        return;
    }
    let (cual, a) = lugar(canal, id);
    if a.cual.load(Ordering::Acquire) != cual {
        return;
    }
    decir_nombres();
    let (inicio, operacion) = (a.desde.load(Ordering::Relaxed), a.operacion.load(Ordering::Relaxed));
    if a.cual.compare_exchange(cual, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        let lugar = servicio_de_este_hilo() * OPERACIONES + (operacion as usize).min(OPERACIONES - 1);
        propios().atendidas.sumar(lugar, u64::try_from(monotonico() - inicio).unwrap_or(0));
    }
}

/// Cada cuánto anota un servicio sus contadores.
const CADA_CONTADORES_NS: i64 = 5_000_000_000;

/// Si ya toca anotar los contadores del servicio (cada 5 s, y solo grabando).
pub fn toca_contar() -> bool {
    if !activa() {
        return false;
    }
    let ahora = monotonico();
    let proximo = &propios().proximos[servicio_de_este_hilo()];
    let toca = ahora >= proximo.load(Ordering::Relaxed);
    if toca {
        proximo.store(ahora + CADA_CONTADORES_NS, Ordering::Relaxed);
    }
    toca
}

/// Un contador suelto de un servicio (`nota::CONTADOR`).
pub fn contador(nombre: &str, valor: u64) {
    anotar(nota::CONTADOR, valor, nombre.as_bytes());
}
