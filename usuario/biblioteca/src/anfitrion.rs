//! Lo de dentro de una máquina virtual: el recurso `Anfitrion` del proceso y
//! las llamadas `Anfitrion*`. El servicio que tiene el recurso lo deja aquí con
//! `guardar`, y lo usan él y los módulos que carga.

use core::sync::atomic::{AtomicU32, Ordering};

use comun::llamadas::{Error, MANIJA_INVALIDA, objetos_anfitrion, operacion_anfitrion};

use crate::compartido::estaticos;
use crate::llamada::{self, Bruta};
use crate::manija::{DominioDma, Interrupcion, Manija, Memoria, Recurso};

pub(crate) struct Propios {
    /// Manija del recurso, que no se cierra; `MANIJA_INVALIDA` sin él.
    recurso: AtomicU32,
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios { recurso: AtomicU32::new(MANIJA_INVALIDA) }
    }
}

/// Deja el recurso para todo el proceso. Solo se guarda el primero.
pub fn guardar(recurso: Recurso) {
    let bruta = recurso.manija().en_bruto();
    if estaticos().anfitrion.recurso.compare_exchange(MANIJA_INVALIDA, bruta, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        core::mem::forget(recurso);
    }
}

fn recurso() -> Result<Bruta, Error> {
    let bruta = estaticos().anfitrion.recurso.load(Ordering::Acquire);
    if bruta == MANIJA_INVALIDA { Err(Error::SinDerechos) } else { Ok(bruta) }
}

fn escalar(operacion: u64, a: u64) -> Result<u64, Error> {
    // SEGURIDAD: las operaciones que pasan por aquí no toman punteros.
    unsafe { llamada::anfitrion(recurso()?, operacion, a, 0, 0) }
}

/// Las manijas que dio la llamada, como propias.
fn objetos(operacion: u64, a: u64) -> Result<([Option<Manija>; 4], u64), Error> {
    let mut brutas = [MANIJA_INVALIDA; 4];
    let valor = llamada::anfitrion_objetos(recurso()?, operacion, a, &mut brutas)?;
    // SEGURIDAD: cada manija recién creada por el núcleo es de quien la recibe.
    let manijas = brutas.map(|b| (b != MANIJA_INVALIDA).then(|| unsafe { Manija::desde_bruto(b) }));
    Ok((manijas, valor))
}

/// Avisa a quien decide la energía que el anfitrión pide apagar o reiniciar.
pub fn pedir_apagado(reiniciar: bool) -> Result<(), Error> {
    escalar(operacion_anfitrion::PEDIR_APAGADO, u64::from(reiniciar)).map(drop)
}

/// Pone la hora de pared en `ns` (desde 1970) si se aparta más de `umbral_ns`
/// (0: siempre). `true` si la cambió.
pub fn fijar_hora(ns: u64, umbral_ns: u64) -> Result<bool, Error> {
    // SEGURIDAD: sin punteros.
    let r = unsafe { llamada::anfitrion(recurso()?, operacion_anfitrion::HORA, ns, umbral_ns, 0) }?;
    Ok(r != 0)
}

/// La memoria del huésped y la que está libre, en bytes.
pub fn memoria() -> Result<(u64, u64), Error> {
    Ok((escalar(operacion_anfitrion::MEMORIA, 0)?, escalar(operacion_anfitrion::MEMORIA, 1)?))
}

/// Un dominio DMA sin traducción: la dirección de bus es la física del huésped.
pub fn dominio_directo() -> Result<DominioDma, Error> {
    let ([dominio, ..], _) = objetos(objetos_anfitrion::DOMINIO, 0)?;
    dominio.map(DominioDma::desde_manija).ok_or(Error::Interno)
}

/// Lo que da Hyper-V para hablar VMBus.
pub struct Synic {
    /// La del SINT de los mensajes; también avisa los sucesos de los canales.
    pub interrupcion: Interrupcion,
    /// Página de mensajes del SynIC de la CPU 0.
    pub mensajes: Memoria,
    /// Página de sucesos del SynIC de la CPU 0.
    pub sucesos: Memoria,
    /// Procesador virtual al que el anfitrión debe avisar.
    pub vp: u32,
}

pub fn hyperv_iniciar() -> Result<Synic, Error> {
    let ([interrupcion, mensajes, sucesos, _], vp) = objetos(objetos_anfitrion::HYPERV, 0)?;
    Ok(Synic {
        interrupcion: interrupcion.map(Interrupcion::desde_manija).ok_or(Error::Interno)?,
        mensajes: mensajes.map(Memoria::desde_manija).ok_or(Error::Interno)?,
        sucesos: sucesos.map(Memoria::desde_manija).ok_or(Error::Interno)?,
        vp: vp as u32,
    })
}

/// `HvCallPostMessage` (0x5C) o `HvCallSignalEvent` (0x5D); `Ok` lleva el estado
/// de la hiperllamada.
pub fn hyperv_llamar(codigo: u32, entrada: &[u8]) -> Result<u16, Error> {
    let puntero = entrada.as_ptr() as u64;
    // SEGURIDAD: el núcleo lee `entrada.len()` bytes de `entrada`, viva.
    let r = unsafe {
        llamada::anfitrion(recurso()?, operacion_anfitrion::HYPERV_LLAMAR, u64::from(codigo), puntero, entrada.len() as u64)
    }?;
    Ok(r as u16)
}

pub fn hyperv_fin_mensaje() -> Result<(), Error> {
    escalar(operacion_anfitrion::HYPERV_FIN_MENSAJE, 0).map(drop)
}

pub fn xen_iniciar() -> Result<(), Error> {
    objetos(objetos_anfitrion::XEN, 0).map(drop)
}

/// Un puerto de sucesos al que se conectará el dominio `remoto`.
pub fn xen_puerto(remoto: u16) -> Result<(Interrupcion, u32), Error> {
    let ([interrupcion, ..], puerto) = objetos(objetos_anfitrion::XEN_PUERTO, u64::from(remoto))?;
    Ok((interrupcion.map(Interrupcion::desde_manija).ok_or(Error::Interno)?, puerto as u32))
}

/// La página de XenStore, su interrupción y su puerto.
pub fn xen_almacen() -> Result<(Memoria, Interrupcion, u32), Error> {
    let ([memoria, interrupcion, ..], puerto) = objetos(objetos_anfitrion::XEN_ALMACEN, 0)?;
    Ok((
        memoria.map(Memoria::desde_manija).ok_or(Error::Interno)?,
        interrupcion.map(Interrupcion::desde_manija).ok_or(Error::Interno)?,
        puerto as u32,
    ))
}

/// La tabla de permisos: `marcos` páginas (o las que se pusieron la primera vez).
pub fn xen_tabla(marcos: usize) -> Result<(Memoria, usize), Error> {
    let ([memoria, ..], puestos) = objetos(objetos_anfitrion::XEN_TABLA, marcos as u64)?;
    Ok((memoria.map(Memoria::desde_manija).ok_or(Error::Interno)?, puestos as usize))
}

pub fn xen_notificar(puerto: u32) -> Result<(), Error> {
    escalar(operacion_anfitrion::XEN_NOTIFICAR, u64::from(puerto)).map(drop)
}

pub fn xen_cerrar(puerto: u32) -> Result<(), Error> {
    escalar(operacion_anfitrion::XEN_CERRAR, u64::from(puerto)).map(drop)
}

/// Presta a Xen las páginas de `memoria` (anónima, hasta 1 MiB); no se deben
/// tocar hasta recuperarlas.
pub fn xen_prestar(memoria: &Memoria) -> Result<u64, Error> {
    escalar(operacion_anfitrion::XEN_PRESTAR, u64::from(memoria.manija().en_bruto()))
}

pub fn xen_recuperar(bloque: u64) -> Result<(), Error> {
    escalar(operacion_anfitrion::XEN_RECUPERAR, bloque).map(drop)
}

/// La puerta trasera de VMware: EAX, EBX, ECX, EDX, ESI, EDI entran y salen.
pub fn vmware_puerta(registros: &mut [u32; 6]) -> Result<(), Error> {
    let puntero = registros.as_mut_ptr() as u64;
    // SEGURIDAD: el núcleo lee y escribe los 24 bytes de `registros`.
    unsafe { llamada::anfitrion(recurso()?, operacion_anfitrion::VMWARE_PUERTA, puntero, 0, 0) }?;
    Ok(())
}
