//! Eventos de energía para los hilos de un mismo proceso.
//!
//! El núcleo entrega los eventos de energía **por proceso**: una sola
//! suscripción (`Recurso::evento_energia`) y una sola máscara de pendientes que
//! se limpia al leerla. Un programa con varios hilos que quieren enterarse (por
//! ejemplo el `anfitrion`, que corre `disco`, `usb`, `red` y `sonido` cada uno en
//! su hilo) no puede leerla desde todos: el primero que la lee se la quita a
//! los demás. Este módulo pone el reparto en un solo lugar:
//!
//! - **Una central por proceso** (`iniciar`): se suscribe una sola vez, tiene
//!   su propio hilo que lee la máscara y la entrega a cada oyente.
//! - **Un oyente por manejador** (`oyente`): un evento propio (`SENALADO`) que
//!   el manejador observa en su puerto junto con sus demás fuentes, y la
//!   máscara de lo que le llegó (`leer`).
//!
//! Los manejadores de aparatos solo oyen dos eventos: `SUSPENDIENDO` (el
//! sistema va a dormir: dejar el aparato quieto y dar su conformidad con
//! `confirmar`) y `REANUDADO` (despertó, de S3 o de S4, o se canceló una
//! suspensión o una hibernación: comprobar que el aparato conserva lo que se le
//! programó y, si no, volver a tomarlo).
//!
//! # La conformidad con una suspensión
//! El núcleo espera hasta 5 s a que todo proceso suscrito dé su conformidad, y
//! su conformidad es la **siguiente lectura** de la máscara después de haber
//! leído `SUSPENDIENDO`. La central la da por todo el proceso: lee, entrega a
//! los oyentes, espera (hasta 4 s) a que cada uno llame a `confirmar` y solo
//! entonces vuelve a leer. Un oyente que no confirma se nombra completo en la
//! consola y la central no da la conformidad: el núcleo cancela la suspensión
//! a los 5 s (`PlazoVencido`), que es lo correcto si un manejador no pudo
//! dejar su aparato quieto.
//!
//! # Quien da un bus a otros
//! Un aparato que cuelga de un bus se detiene y vuelve a andar **por** ese bus.
//! El manejador del bus oye con `oyente_de_bus`: la suspensión le llega cuando
//! los demás ya confirmaron, y al reanudar es el primero; los demás esperan a
//! que llame a `reanudado` (hasta 2 s).
//!
//! # De dónde sale el recurso
//! Quien lanza el programa le da en su mensaje inicial un recurso de energía
//! (`papel::RECURSO`, nombre `NOMBRE_ENTREGA`); `iniciar_desde` lo toma. Sin él
//! no hay central y `oyente` devuelve `NoEncontrado`: el manejador sigue sin
//! oír la energía y lo dice.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Instante, PLAZO_INFINITO, TipoObjeto, evento_energia, papel, senales};

use crate::compartido::estaticos;
use crate::eprintln;
use crate::entrada::Inicio;
use crate::hilo;
use crate::llamada::Error;
use crate::manija::{Evento, Recurso};
use crate::sinc::{Condvar, Mutex, Una};
use crate::tiempo::{Duracion, plazo_en};

/// Nombre con que se entrega el recurso de energía en el mensaje inicial.
pub const NOMBRE_ENTREGA: &str = "energia";

/// `SUSPENDIENDO` y `REANUDADO`: lo único que se reparte a los oyentes.
pub const SUSPENDIENDO: u32 = evento_energia::SUSPENDIENDO;
pub const REANUDADO: u32 = evento_energia::REANUDADO;
const REPARTIDOS: u32 = SUSPENDIENDO | REANUDADO;

/// Cuánto espera la central la conformidad de sus oyentes (el núcleo espera 5 s).
const PLAZO_CONFORMIDAD: Duracion = Duracion::desde_ms(4_000);
/// Cuánto esperan los demás a que vuelvan los buses.
const PLAZO_BUSES: Duracion = Duracion::desde_ms(2_000);
/// Pila del hilo de la central.
const PILA_CENTRAL: usize = 64 * 1024;

/// Lo que un oyente sabe de sí: lo que lee `inicio` para comprobar que el
/// manejador está suscrito y lo que ha pasado desde que arrancó.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InformeEnergia {
    /// 1 si el manejador oye los eventos de energía (hay central viva y oyente).
    pub suscrito: u32,
    /// `SUSPENDIENDO` recibidos.
    pub suspensiones: u64,
    /// `REANUDADO` recibidos.
    pub reanudaciones: u64,
    /// Veces que, al reanudar, tuvo que volver a tomar su aparato.
    pub retomados: u64,
    /// Veces que no pudo comprobar o volver a tomar su aparato.
    pub fallidos: u64,
}

/// Bytes de un `InformeEnergia` en un mensaje.
pub const BYTES_INFORME: usize = 40;

impl InformeEnergia {
    /// El informe como viaja en un mensaje: cinco enteros de 64 bits, en el orden
    /// de la máquina.
    pub fn a_bytes(&self) -> [u8; BYTES_INFORME] {
        let mut b = [0u8; BYTES_INFORME];
        let campos = [u64::from(self.suscrito), self.suspensiones, self.reanudaciones, self.retomados, self.fallidos];
        for (k, c) in campos.iter().enumerate() {
            b[8 * k..8 * k + 8].copy_from_slice(&c.to_ne_bytes());
        }
        b
    }

    /// Lo contrario de `a_bytes`; `None` si faltan bytes.
    pub fn desde_bytes(b: &[u8]) -> Option<InformeEnergia> {
        if b.len() < BYTES_INFORME {
            return None;
        }
        let campo = |k: usize| {
            let mut x = [0u8; 8];
            x.copy_from_slice(&b[8 * k..8 * k + 8]);
            u64::from_ne_bytes(x)
        };
        Some(InformeEnergia {
            suscrito: campo(0) as u32,
            suspensiones: campo(1),
            reanudaciones: campo(2),
            retomados: campo(3),
            fallidos: campo(4),
        })
    }
}

/// Lo que la central le deja a un oyente.
struct Buzon {
    nombre: &'static str,
    /// Otros manejadores dependen de este.
    de_bus: bool,
    /// Reanudaciones que ya terminó de atender.
    terminadas: AtomicU64,
    evento: Evento,
    pendientes: AtomicU32,
    /// Generación de suspensión avisada y confirmada (0 = ninguna).
    avisada: AtomicU64,
    confirmada: AtomicU64,
    suspensiones: AtomicU64,
    reanudaciones: AtomicU64,
    retomados: AtomicU64,
    fallidos: AtomicU64,
}

struct Estado {
    oyentes: Vec<Arc<Buzon>>,
    generacion: u64,
}

struct Central {
    estado: Mutex<Estado>,
    /// Avisa a la central que un oyente confirmó o se fue.
    confirmacion: Condvar,
    /// La central sigue leyendo los eventos del núcleo.
    viva: AtomicBool,
}

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    central: Una<Central>,
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios { central: Una::new() }
    }
}

/// La central del proceso, si se inició.
fn central() -> &'static Una<Central> {
    &estaticos().energia.central
}

/// Toma del mensaje inicial el recurso de energía (`papel::RECURSO`, nombre
/// `NOMBRE_ENTREGA`) y pone en marcha la central. `true` si quedó en marcha; si
/// el mensaje no trae el recurso, `false` (no es un fallo: el programa corre sin
/// oír la energía). Un fallo al suscribirse se escribe completo.
pub fn iniciar_desde(inicio: &mut Inicio) -> bool {
    let Some(m) = inicio.tomar_papel(papel::RECURSO, Some(NOMBRE_ENTREGA)) else {
        return false;
    };
    if m.tipo != Some(TipoObjeto::Recurso) {
        eprintln!("energia: la manija «{}» del mensaje inicial no es un recurso (tipo {:?}): se cierra", NOMBRE_ENTREGA, m.tipo);
        return false;
    }
    match iniciar(Recurso::desde_manija(m.manija)) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("energia: no se pudo poner en marcha la central de eventos de energía: {} ({:?})", e.nombre(), e);
            false
        }
    }
}

/// Se suscribe a los eventos de energía con `recurso` (de tipo energía) y crea el
/// hilo de la central. Una sola vez por proceso: la segunda llamada da
/// `EstadoIncorrecto`.
pub fn iniciar(recurso: Recurso) -> Result<(), Error> {
    let evento = recurso.evento_energia()?;
    let central = Central {
        estado: Mutex::new(Estado { oyentes: Vec::new(), generacion: 0 }),
        confirmacion: Condvar::new(),
        viva: AtomicBool::new(true),
    };
    if self::central().iniciar(central).is_err() {
        return Err(Error::EstadoIncorrecto);
    }
    let hilo = hilo::crear("energia", PILA_CENTRAL, Box::new(move || ciclo(&recurso, &evento)))?;
    hilo.desprender();
    Ok(())
}

/// `true` si hay una central en marcha en este proceso.
pub fn hay_central() -> bool {
    self::central().obtener().is_some_and(|c| c.viva.load(Ordering::Acquire))
}

/// Un oyente nuevo para el manejador `nombre`. `NoEncontrado` si el proceso no
/// tiene central (no se le dio el recurso de energía) o ya no está viva.
pub fn oyente(nombre: &'static str) -> Result<Oyente, Error> {
    nuevo_oyente(nombre, false)
}

/// Como `oyente`, para el manejador de un bus del que cuelgan aparatos de otros.
pub fn oyente_de_bus(nombre: &'static str) -> Result<Oyente, Error> {
    nuevo_oyente(nombre, true)
}

fn nuevo_oyente(nombre: &'static str, de_bus: bool) -> Result<Oyente, Error> {
    let central = self::central().obtener().ok_or(Error::NoEncontrado)?;
    if !central.viva.load(Ordering::Acquire) {
        return Err(Error::NoEncontrado);
    }
    let buzon = Arc::new(Buzon {
        nombre,
        de_bus,
        terminadas: AtomicU64::new(0),
        evento: Evento::crear()?,
        pendientes: AtomicU32::new(0),
        avisada: AtomicU64::new(0),
        confirmada: AtomicU64::new(0),
        suspensiones: AtomicU64::new(0),
        reanudaciones: AtomicU64::new(0),
        retomados: AtomicU64::new(0),
        fallidos: AtomicU64::new(0),
    });
    let mut estado = central.estado.tomar();
    estado.oyentes.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    estado.oyentes.push(buzon.clone());
    Ok(Oyente { buzon })
}

/// Un manejador que oye los eventos de energía. Al soltarlo deja de oír.
pub struct Oyente {
    buzon: Arc<Buzon>,
}

impl Oyente {
    /// El evento que se activa (`senales::SENALADO`) cuando llegó algo; se
    /// observa en el puerto del manejador con `modo_espera::NIVEL`. Se limpia
    /// al llamar a `leer`.
    pub fn evento(&self) -> &Evento {
        &self.buzon.evento
    }

    /// Lo que llegó desde la última lectura (`SUSPENDIENDO` y `REANUDADO`) y
    /// limpia el evento.
    pub fn leer(&self) -> u32 {
        let _ = self.buzon.evento.desactivar();
        self.buzon.pendientes.swap(0, Ordering::AcqRel)
    }

    /// Da la conformidad de este manejador con la suspensión avisada: ya dejó
    /// su aparato quieto. La central no da la del proceso hasta que todos sus
    /// oyentes la dan.
    pub fn confirmar(&self) {
        let avisada = self.buzon.avisada.load(Ordering::Acquire);
        self.buzon.confirmada.store(avisada, Ordering::Release);
        if let Some(c) = self::central().obtener() {
            // Se toma el mutex para no avisar entre la comprobación de la
            // central y su espera.
            let _g = c.estado.tomar();
            c.confirmacion.avisar_todos();
        }
    }

    /// Terminó de atender `REANUDADO`. Solo hace falta en un `oyente_de_bus`.
    pub fn reanudado(&self) {
        self.buzon.terminadas.store(self.buzon.reanudaciones.load(Ordering::Acquire), Ordering::Release);
        if let Some(c) = self::central().obtener() {
            let _g = c.estado.tomar();
            c.confirmacion.avisar_todos();
        }
    }

    /// Anota el resultado de una reanudación: `retomado` si hubo que volver a
    /// tomar el aparato, `fallido` si no se pudo comprobar o volver a tomar.
    pub fn anotar_reanudado(&self, retomado: bool, fallido: bool) {
        if retomado {
            self.buzon.retomados.fetch_add(1, Ordering::Relaxed);
        }
        if fallido {
            self.buzon.fallidos.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Lo que el manejador sabe de sí en cuanto a energía.
    pub fn informe(&self) -> InformeEnergia {
        InformeEnergia {
            suscrito: u32::from(hay_central()),
            suspensiones: self.buzon.suspensiones.load(Ordering::Relaxed),
            reanudaciones: self.buzon.reanudaciones.load(Ordering::Relaxed),
            retomados: self.buzon.retomados.load(Ordering::Relaxed),
            fallidos: self.buzon.fallidos.load(Ordering::Relaxed),
        }
    }

    /// El nombre con que se registró.
    pub fn nombre(&self) -> &'static str {
        self.buzon.nombre
    }
}

impl Drop for Oyente {
    fn drop(&mut self) {
        if let Some(c) = self::central().obtener() {
            let mut estado = c.estado.tomar();
            estado.oyentes.retain(|b| !Arc::ptr_eq(b, &self.buzon));
            c.confirmacion.avisar_todos();
        }
    }
}

/// El hilo de la central: lee la máscara del núcleo, la entrega y da la
/// conformidad cuando todos los oyentes la dieron.
fn ciclo(recurso: &Recurso, evento: &Evento) -> i64 {
    let central = match self::central().obtener() {
        Some(c) => c,
        None => return -(Error::Interno as i64),
    };
    loop {
        let mut mascara = match recurso.eventos_energia() {
            Ok(m) => m,
            Err(e) => return terminar(central, "EnergiaEventos", e),
        };
        while mascara != 0 {
            if !entregar(central, mascara) {
                // Sin la conformidad de todos no se lee otra vez: esa lectura
                // sería la conformidad del proceso. El núcleo cancela la
                // suspensión y entrega `REANUDADO`, que despierta a la central.
                break;
            }
            // Si había una suspensión avisada, esta lectura es la conformidad
            // del proceso (el núcleo la cuenta cuando ya leímos `SUSPENDIENDO`
            // y esta lectura no lo trae).
            mascara = match recurso.eventos_energia() {
                Ok(m) => m,
                Err(e) => return terminar(central, "EnergiaEventos", e),
            };
        }
        match evento.esperar(senales::ENERGIA, PLAZO_INFINITO) {
            Ok(_) | Err(Error::Interrumpido) => {}
            Err(e) => return terminar(central, "ObjetoEsperar(evento de energía)", e),
        }
    }
}

fn terminar(central: &Central, que: &str, e: Error) -> i64 {
    central.viva.store(false, Ordering::Release);
    eprintln!(
        "energia: {} falló: {} ({:?}); el proceso deja de oír los eventos de energía y sus manejadores no sabrán cuándo reanudar",
        que,
        e.nombre(),
        e
    );
    -(e as i64)
}

/// A qué oyentes se les entrega algo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quienes {
    Todos,
    Buses,
    Demas,
}

impl Quienes {
    fn incluye(self, b: &Buzon) -> bool {
        self == Quienes::Todos || b.de_bus == (self == Quienes::Buses)
    }
}

/// Entrega lo que interesa de `mascara`, con los buses al final al dormir y al
/// principio al despertar. `false` si a una suspensión le faltó una conformidad.
fn entregar(central: &Central, mascara: u32) -> bool {
    let propios = mascara & REPARTIDOS;
    if propios == 0 {
        return true;
    }
    let plazo = plazo_en(PLAZO_CONFORMIDAD);
    if !central.estado.tomar().oyentes.iter().any(|b| b.de_bus) {
        let suspension = repartir(central, propios, Quienes::Todos);
        return suspension == 0 || esperar_conformidad(central, suspension, Quienes::Todos, plazo);
    }
    let mut conformes = true;
    if propios & SUSPENDIENDO != 0 {
        for quienes in [Quienes::Demas, Quienes::Buses] {
            let suspension = repartir(central, SUSPENDIENDO, quienes);
            if !esperar_conformidad(central, suspension, quienes, plazo) {
                conformes = false;
                break;
            }
        }
    }
    if propios & REANUDADO != 0 {
        repartir(central, REANUDADO, Quienes::Buses);
        esperar_buses(central);
        repartir(central, REANUDADO, Quienes::Demas);
    }
    conformes
}

/// Espera a que los buses vuelvan. Si uno no lo hace, los demás siguen: los
/// aparatos que cuelgan de él fallarán y lo dirán.
fn esperar_buses(central: &Central) {
    let plazo = plazo_en(PLAZO_BUSES);
    let falta = |b: &Buzon| b.de_bus && b.terminadas.load(Ordering::Acquire) < b.reanudaciones.load(Ordering::Acquire);
    let mut estado = central.estado.tomar();
    while estado.oyentes.iter().any(|b| falta(b)) {
        let (e, vencido) = central.confirmacion.esperar_hasta(estado, plazo);
        estado = e;
        if vencido {
            for b in estado.oyentes.iter().filter(|b| falta(b)) {
                eprintln!("energia: {} no terminó de reanudar sus buses en {}; los demás siguen sin esperarlo", b.nombre, PLAZO_BUSES);
            }
            return;
        }
    }
}

/// Entrega `propios` a esos oyentes. Devuelve la generación de suspensión
/// avisada, o 0 si no hubo `SUSPENDIENDO`.
fn repartir(central: &Central, propios: u32, quienes: Quienes) -> u64 {
    let mut estado = central.estado.tomar();
    let generacion = if propios & SUSPENDIENDO != 0 {
        estado.generacion += 1;
        estado.generacion
    } else {
        0
    };
    for b in estado.oyentes.iter().filter(|b| quienes.incluye(b)) {
        if generacion != 0 {
            b.avisada.store(generacion, Ordering::Release);
            b.suspensiones.fetch_add(1, Ordering::Relaxed);
        }
        if propios & REANUDADO != 0 {
            b.reanudaciones.fetch_add(1, Ordering::Relaxed);
        }
        b.pendientes.fetch_or(propios, Ordering::AcqRel);
        let _ = b.evento.activar();
    }
    generacion
}

/// Espera a que esos oyentes confirmen la suspensión `generacion`, hasta
/// `plazo`. Los que no lo hicieron se nombran en la consola y se
/// devuelve `false`.
fn esperar_conformidad(central: &Central, generacion: u64, quienes: Quienes, plazo: Instante) -> bool {
    let mut estado = central.estado.tomar();
    loop {
        let faltan: Vec<&'static str> = estado
            .oyentes
            .iter()
            .filter(|b| quienes.incluye(b) && b.confirmada.load(Ordering::Acquire) < generacion)
            .map(|b| b.nombre)
            .collect();
        if faltan.is_empty() {
            return true;
        }
        let (e, vencido) = central.confirmacion.esperar_hasta(estado, plazo);
        estado = e;
        if vencido {
            let faltan: Vec<&'static str> = estado
                .oyentes
                .iter()
                .filter(|b| quienes.incluye(b) && b.confirmada.load(Ordering::Acquire) < generacion)
                .map(|b| b.nombre)
                .collect();
            if !faltan.is_empty() {
                eprintln!(
                    "energia: la suspensión {} no tiene la conformidad de {} tras {}: el proceso no la da y el núcleo la cancelará",
                    generacion,
                    faltan.join(", "),
                    PLAZO_CONFORMIDAD
                );
                return false;
            }
            return true;
        }
    }
}
