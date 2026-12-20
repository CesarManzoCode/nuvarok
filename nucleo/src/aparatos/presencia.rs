//! Presencia de aparatos y avisos de aparatos a modo usuario.
//!
//! El núcleo no decide nada sobre aparatos que aparecen o desaparecen: lo
//! observa y lo avisa. Quien tenga el recurso `Aparatos` suscribe un puerto
//! con `AparatoEventos` y recibe un paquete `paquete::APARATO` por cada
//! cambio (ver `comun::llamadas::evento_aparato`); la política (nombres,
//! qué manejador toma qué, qué hacer cuando algo se va) es de modo usuario.
//!
//! # Qué se observa
//! - **Ranuras con conexión en caliente**: puertos PCIe raíz o de bajada con
//!   ranura implementada y capacidad de conexión en caliente. Solo se leen el
//!   estado de la ranura (hay tarjeta) y el del enlace; el núcleo no escribe
//!   en la ranura ni le da o quita energía.
//! - **Funciones del registro**: una función que deja de responder (lee
//!   todo unos) queda retirada; si vuelve a responder la misma (mismos
//!   identificadores), se le restaura la configuración del arranque. Si
//!   responde otra, se avisa como desconocida y la retirada sigue retirada.
//! - **Funciones fuera del registro** en el bus secundario de una ranura con
//!   enlace: se avisan como desconocidas (el registro de funciones se arma al
//!   arrancar y no crece).
//!
//! # Cuándo se revisa
//! Un hilo del núcleo («aparatos») revisa cada segundo si hay ranuras con
//! conexión en caliente, y siempre que alguien lo pide con `pedir_revision`
//! (las notificaciones de ACPI de revisar bus, revisar aparato y pedido de
//! expulsión lo piden).
//!
//! # Orden de candados
//! `VIGILANCIA` → estado de una función → acceso de la función. `avisar`
//! (`SUSCRIPCIONES` → candados internos de cada puerto) nunca se llama con
//! ninguno de los anteriores tomado.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::{Error, PLAZO_INFINITO, Paquete, evento_aparato, paquete, senales};

use super::aparato::{Aparato, ConfigGuardada};
use super::pci::{Direccion, Funcion, comando, reg};
use super::{buscar, ecam, funciones, interrupcion};
use crate::objetos::{Objeto, Puerto};
use crate::sinc::{Candado, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Suscripciones como mucho.
pub const MAX_SUSCRIPCIONES: usize = 64;
/// Periodo de revisión cuando hay ranuras con conexión en caliente.
const PERIODO_NS: i64 = 1_000_000_000;

/// Tipos de puerto PCIe con ranura posible.
const PUERTO_RAIZ: u8 = 0x4;
const PUERTO_BAJADA: u8 = 0x6;

/// Registros de la capacidad PCIe que se leen.
mod pcie_ranura {
    /// Capacidades PCIe: bit 8 = ranura implementada.
    pub const CAPACIDADES: u16 = 0x02;
    pub const RANURA_IMPLEMENTADA: u16 = 1 << 8;
    /// Capacidades del enlace: bit 20 = informa si la capa de enlace está activa.
    pub const CAP_ENLACE: u16 = 0x0C;
    pub const INFORMA_ENLACE: u32 = 1 << 20;
    /// Estado del enlace: bit 13 = capa de enlace activa.
    pub const ESTADO_ENLACE: u16 = 0x12;
    pub const ENLACE_ACTIVO: u16 = 1 << 13;
    /// Capacidades de la ranura: bit 6 = conexión en caliente.
    pub const CAP_RANURA: u16 = 0x14;
    pub const EN_CALIENTE: u32 = 1 << 6;
    /// Estado de la ranura: bit 6 = hay tarjeta.
    pub const ESTADO_RANURA: u16 = 0x1A;
    pub const HAY_TARJETA: u16 = 1 << 6;
}

struct Suscripcion {
    puerto: Arc<Puerto>,
    clave: u64,
}

/// Una ranura con conexión en caliente: el puerto y lo último visto.
struct Ranura {
    indice: usize,
    pcie: u16,
    informa_enlace: bool,
    tarjeta: bool,
    enlace: bool,
}

/// Lo que la revisión recuerda entre una vuelta y otra.
struct Vigilancia {
    ranuras: Vec<Ranura>,
    /// Configuración de cada función tal como quedó al arrancar (por índice).
    arranque: Vec<ConfigGuardada>,
    /// Identificadores de cada función al arrancar (fabricante | aparato << 16).
    ids: Vec<u32>,
    /// Funciones retiradas que respondieron con otros identificadores (ya avisadas).
    distintas: Vec<Option<u32>>,
    /// Funciones fuera del registro ya avisadas, con sus identificadores.
    desconocidas: BTreeMap<Direccion, u32>,
}

static SUSCRIPCIONES: Candado<Vec<Suscripcion>> = Candado::new(Vec::new());
static GENERACION: AtomicU64 = AtomicU64::new(0);
static VIGILANCIA: Una<Candado<Vigilancia>> = Una::new();
static HAY_RANURAS: AtomicBool = AtomicBool::new(false);
static REVISAR: AtomicBool = AtomicBool::new(false);
static TRABAJO: ColaEspera = ColaEspera::nueva();

/// Suscribe `puerto` a los avisos de aparatos con `clave`. Devuelve la
/// generación actual: el primer aviso que reciba tendrá la siguiente.
pub fn suscribir(puerto: Arc<Puerto>, clave: u64) -> Result<u64, Error> {
    let mut lista = SUSCRIPCIONES.lock();
    lista.retain(|s| !s.puerto.esta_cerrado());
    if lista.len() >= MAX_SUSCRIPCIONES {
        return Err(Error::SinRecursos);
    }
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    lista.push(Suscripcion { puerto, clave });
    Ok(GENERACION.load(Ordering::Acquire))
}

/// Avisa un cambio a cada suscripción. `ids` = fabricante | aparato << 16.
/// Nunca con el estado de una función tomado; no duerme. Devuelve los datos
/// del paquete (con su generación), para quien deba repetirlo a otro puerto.
pub(super) fn avisar(evento: u32, direccion: Direccion, ids: u32, detalle: u32, proceso: u64) -> [u64; 4] {
    let mut lista = SUSCRIPCIONES.lock();
    // La generación avanza bajo el mismo candado que reparte: cada puerto ve
    // las generaciones en orden.
    let generacion = GENERACION.fetch_add(1, Ordering::AcqRel) + 1;
    let datos = [
        u64::from(evento) | (u64::from(direccion.empacada()) << 32),
        generacion,
        u64::from(ids) | (u64::from(detalle) << 32),
        proceso,
    ];
    lista.retain(|s| {
        // Puede hacer crecer la cola (como un paquete de programa): `avisar`
        // nunca corre en una interrupción.
        match s.puerto.encolar_usuario(Paquete { clave: s.clave, tipo: paquete::APARATO, estado: 0, datos }) {
            Ok(()) => true,
            Err(Error::EstadoIncorrecto) => false,
            // Sin lugar: el suscriptor ve el salto de generación y vuelve a enumerar.
            Err(_) => true,
        }
    });
    datos
}

/// Generación del último aviso.
pub fn generacion() -> u64 {
    GENERACION.load(Ordering::Acquire)
}

/// Pide una revisión de presencia al hilo «aparatos» (desde cualquier contexto).
pub fn pedir_revision() {
    REVISAR.store(true, Ordering::Release);
    TRABAJO.despertar_todos();
}

/// Identificadores de una función como en el aviso.
fn ids_de(f: &Funcion) -> u32 {
    u32::from(f.fabricante) | (u32::from(f.aparato) << 16)
}

/// Prepara la vigilancia (al final de `aparatos::iniciar`, con el registro
/// armado) y arranca el hilo «aparatos».
pub(super) fn iniciar() -> Result<(), Error> {
    let lista = funciones();
    let mut ranuras = Vec::new();
    let mut arranque = Vec::new();
    let mut ids = Vec::new();
    let mut distintas = Vec::new();
    arranque.try_reserve_exact(lista.len()).map_err(|_| Error::SinMemoria)?;
    ids.try_reserve_exact(lista.len()).map_err(|_| Error::SinMemoria)?;
    distintas.try_reserve_exact(lista.len()).map_err(|_| Error::SinMemoria)?;
    for (i, f) in lista.iter().enumerate() {
        arranque.push(ConfigGuardada::de(f));
        ids.push(ids_de(f));
        distintas.push(None);
        let Some(o) = f.caps.pcie else { continue };
        if !matches!(f.caps.tipo_puerto, PUERTO_RAIZ | PUERTO_BAJADA) {
            continue;
        }
        if f.leer16(o + pcie_ranura::CAPACIDADES) & pcie_ranura::RANURA_IMPLEMENTADA == 0 {
            continue;
        }
        if f.leer32(o + pcie_ranura::CAP_RANURA) & pcie_ranura::EN_CALIENTE == 0 {
            continue;
        }
        let informa_enlace = f.leer32(o + pcie_ranura::CAP_ENLACE) & pcie_ranura::INFORMA_ENLACE != 0;
        let (tarjeta, enlace) = leer_ranura(f, o, informa_enlace);
        crate::info!(
            "aparatos: ranura con conexión en caliente en {}: {}, enlace {}",
            f.direccion,
            if tarjeta { "con tarjeta" } else { "vacía" },
            if enlace { "activo" } else { "caído" }
        );
        ranuras.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        ranuras.push(Ranura { indice: i, pcie: o, informa_enlace, tarjeta, enlace });
    }
    HAY_RANURAS.store(!ranuras.is_empty(), Ordering::Release);
    let cantidad = ranuras.len();
    if VIGILANCIA
        .iniciar(Candado::new(Vigilancia { ranuras, arranque, ids, distintas, desconocidas: BTreeMap::new() }))
        .is_err()
    {
        return Err(Error::EstadoIncorrecto);
    }
    crate::tareas::hilo_del_nucleo("aparatos", hilo_presencia, 0)?;
    crate::info!(
        "aparatos: vigilancia de presencia lista ({} ranuras con conexión en caliente; {})",
        cantidad,
        if cantidad > 0 { "revisión cada segundo" } else { "revisión solo a pedido" }
    );
    Ok(())
}

/// Hay tarjeta y enlace activo en la ranura.
fn leer_ranura(f: &Funcion, o: u16, informa_enlace: bool) -> (bool, bool) {
    let tarjeta = f.leer16(o + pcie_ranura::ESTADO_RANURA) & pcie_ranura::HAY_TARJETA != 0;
    let enlace = if informa_enlace {
        f.leer16(o + pcie_ranura::ESTADO_ENLACE) & pcie_ranura::ENLACE_ACTIVO != 0
    } else {
        tarjeta
    };
    (tarjeta, enlace)
}

fn hilo_presencia(_dato: usize) {
    loop {
        let plazo = if HAY_RANURAS.load(Ordering::Acquire) {
            crate::reloj::monotonico().saturating_add(PERIODO_NS)
        } else {
            PLAZO_INFINITO
        };
        let _ = TRABAJO.esperar_mientras(|| !REVISAR.load(Ordering::Acquire), plazo, Interrumpible::No);
        REVISAR.store(false, Ordering::Release);
        revisar();
    }
}

/// Un aviso por emitir (se juntan y se emiten sin candados tomados).
struct Pendiente {
    evento: u32,
    direccion: Direccion,
    ids: u32,
    detalle: u32,
}

/// Una vuelta de revisión: ranuras, funciones del registro y buses de las
/// ranuras con enlace.
fn revisar() {
    let Some(vigilancia) = VIGILANCIA.intentar_obtener() else { return };
    let mut avisos: Vec<Pendiente> = Vec::new();
    {
        let mut v = vigilancia.lock();
        revisar_ranuras(&mut v, &mut avisos);
    }
    revisar_funciones(vigilancia, &mut avisos);
    {
        let mut v = vigilancia.lock();
        revisar_desconocidas(&mut v, &mut avisos);
    }
    for a in avisos {
        avisar(a.evento, a.direccion, a.ids, a.detalle, 0);
    }
}

fn anotar(avisos: &mut Vec<Pendiente>, evento: u32, direccion: Direccion, ids: u32, detalle: u32) {
    if avisos.try_reserve(1).is_err() {
        crate::aviso!("aparatos: sin memoria para avisar el cambio de {}; se avisa en la próxima revisión", direccion);
        return;
    }
    avisos.push(Pendiente { evento, direccion, ids, detalle });
}

fn revisar_ranuras(v: &mut Vigilancia, avisos: &mut Vec<Pendiente>) {
    let lista = funciones();
    for r in v.ranuras.iter_mut() {
        let Some(f) = lista.get(r.indice) else { continue };
        let (tarjeta, enlace) = leer_ranura(f, r.pcie, r.informa_enlace);
        if (tarjeta, enlace) == (r.tarjeta, r.enlace) {
            continue;
        }
        crate::info!(
            "aparatos: la ranura de {} cambió: {}, enlace {}",
            f.direccion,
            if tarjeta { "con tarjeta" } else { "vacía" },
            if enlace { "activo" } else { "caído" }
        );
        r.tarjeta = tarjeta;
        r.enlace = enlace;
        anotar(avisos, evento_aparato::RANURA, f.direccion, ids_de(f), u32::from(tarjeta) | (u32::from(enlace) << 1));
    }
}

/// Objeto `Aparato` de la entrega en curso, si sigue vivo.
fn objeto_entregado(f: &Funcion) -> Option<Arc<Aparato>> {
    let est = f.estado.lock();
    if !est.entregado {
        return None;
    }
    est.objeto.as_ref().and_then(Weak::upgrade)
}

fn revisar_funciones(vigilancia: &Candado<Vigilancia>, avisos: &mut Vec<Pendiente>) {
    for (i, f) in funciones().iter().enumerate() {
        {
            let est = f.estado.lock();
            if est.reiniciando {
                continue;
            }
        }
        let leido = ecam::leer32(f.direccion, reg::FABRICANTE);
        let (esperado, retirado) = {
            let v = vigilancia.lock();
            (v.ids.get(i).copied().unwrap_or(0), f.estado.lock().retirado)
        };
        if !retirado && leido == u32::MAX {
            f.estado.lock().retirado = true;
            crate::aviso!("aparatos: {} dejó de responder: queda retirada", f.direccion);
            if let Some(a) = objeto_entregado(f) {
                a.senales().activar(senales::RETIRADO);
            }
            anotar(avisos, evento_aparato::RETIRADO, f.direccion, esperado, 0);
        } else if retirado && leido == esperado {
            regreso(vigilancia, i, f);
            crate::info!("aparatos: {} volvió a responder; se restauró su configuración del arranque", f.direccion);
            anotar(avisos, evento_aparato::REGRESO, f.direccion, esperado, 0);
        } else if retirado && leido != u32::MAX {
            let mut v = vigilancia.lock();
            if v.distintas.get(i).copied().flatten() != Some(leido) {
                if let Some(d) = v.distintas.get_mut(i) {
                    *d = Some(leido);
                }
                drop(v);
                crate::aviso!(
                    "aparatos: en {} responde {:04x}:{:04x} en lugar de {:04x}:{:04x}; no se entrega hasta el próximo arranque",
                    f.direccion,
                    leido & 0xFFFF,
                    leido >> 16,
                    esperado & 0xFFFF,
                    esperado >> 16
                );
                anotar(avisos, evento_aparato::DESCONOCIDO, f.direccion, leido, 0);
            }
        }
    }
}

/// La misma función volvió: configuración del arranque (bus maestro apagado,
/// INTx apagado); si estaba entregada, sus interrupciones se revocan (el
/// aparato las perdió) y queda decodificando como al entregarse.
fn regreso(vigilancia: &Candado<Vigilancia>, i: usize, f: &'static Funcion) {
    {
        let mut v = vigilancia.lock();
        if let Some(c) = v.arranque.get(i) {
            f.apagar_bus_maestro();
            c.restaurar(f);
        }
        if let Some(d) = v.distintas.get_mut(i) {
            *d = None;
        }
    }
    let objeto = {
        let mut est = f.estado.lock();
        est.retirado = false;
        if est.entregado {
            interrupcion::revocar_todas(f, &mut est);
            f.apagar_bus_maestro();
            f.modificar16(
                reg::COMANDO,
                comando::BUS_MAESTRO | comando::ES | comando::MEMORIA,
                f.decodificacion_necesaria() | comando::SIN_INTX,
            );
            est.objeto.as_ref().and_then(Weak::upgrade)
        } else {
            None
        }
    };
    if let Some(a) = objeto {
        a.senales().limpiar(senales::RETIRADO);
    }
}

/// Tras un reinicio del enlace (`errores_pcie`): escribe la configuración del
/// arranque de la función `i` (con el bus maestro apagado). No toca su estado
/// de entrega. Devuelve `false` si no hay copia del arranque.
pub(super) fn restaurar_arranque(i: usize, f: &Funcion) -> bool {
    let Some(vigilancia) = VIGILANCIA.intentar_obtener() else { return false };
    let v = vigilancia.lock();
    match v.arranque.get(i) {
        Some(c) => {
            f.apagar_bus_maestro();
            c.restaurar(f);
            true
        }
        None => false,
    }
}

/// Identificadores de la función `i` al arrancar (fabricante | aparato << 16).
pub(super) fn ids_arranque(i: usize) -> Option<u32> {
    VIGILANCIA.intentar_obtener()?.lock().ids.get(i).copied()
}

fn revisar_desconocidas(v: &mut Vigilancia, avisos: &mut Vec<Pendiente>) {
    let lista = funciones();
    // Buses secundarios de las ranuras con enlace.
    let mut buses: Vec<(u16, u8)> = Vec::new();
    for r in &v.ranuras {
        let Some(f) = lista.get(r.indice) else { continue };
        if !r.enlace {
            continue;
        }
        if let Some((secundario, _)) = f.buses_puente
            && buses.try_reserve(1).is_ok()
        {
            buses.push((f.direccion.segmento, secundario));
        }
    }
    let mut vistas: Vec<Direccion> = Vec::new();
    for &(segmento, bus) in &buses {
        if ecam::mapear_bus(segmento, bus).is_err() {
            continue;
        }
        let mut funciones_dispositivo = 1;
        let mut fn_ = 0u8;
        while fn_ < funciones_dispositivo {
            let d = Direccion::nueva(segmento, bus, 0, fn_);
            fn_ += 1;
            let ids = ecam::leer32(d, reg::FABRICANTE);
            if ids == u32::MAX || ids & 0xFFFF == 0xFFFF {
                continue;
            }
            if d.funcion == 0 && ecam::leer8(d, reg::TIPO_CABECERA) & 0x80 != 0 {
                funciones_dispositivo = 8;
            }
            if buscar(d).is_some() {
                continue;
            }
            if vistas.try_reserve(1).is_ok() {
                vistas.push(d);
            }
            if v.desconocidas.get(&d) != Some(&ids) {
                crate::aviso!(
                    "aparatos: apareció {} ({:04x}:{:04x}) fuera del registro; no se entrega hasta el próximo arranque",
                    d,
                    ids & 0xFFFF,
                    ids >> 16
                );
                v.desconocidas.insert(d, ids);
                anotar(avisos, evento_aparato::DESCONOCIDO, d, ids, 0);
            }
        }
    }
    let idas: Vec<(Direccion, u32)> =
        v.desconocidas.iter().filter(|(d, _)| !vistas.contains(d)).map(|(&d, &ids)| (d, ids)).collect();
    for (d, ids) in idas {
        v.desconocidas.remove(&d);
        crate::info!("aparatos: {} fuera del registro dejó de responder", d);
        anotar(avisos, evento_aparato::DESCONOCIDO_RETIRADO, d, ids, 0);
    }
}
