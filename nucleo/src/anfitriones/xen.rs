//! Xen (huésped HVM): la página de hiperllamadas, `shared_info`, los canales de
//! sucesos sobre un vector, el anillo de XenStore y los marcos de la tabla de
//! permisos. XenStore, XenBus y los permisos en sí son del módulo
//! `ctl-buses-xen`. La ABI es la de las cabeceras públicas de Xen.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::Tipo;
use crate::aparatos::InterrupcionUsuario;
use crate::cpu::{MarcoInterrupcion, interrupciones, msr, registros};
use crate::memoria::{self, DirFisica, Fijacion, PAGINA, fisica::Zona};
use crate::sinc::{Candado, Una};

const DOMINIO_PROPIO: u16 = 0x7FF0;
const MEM_AGREGAR_A_MAPA: u64 = 7;
const ESPACIO_SHARED_INFO: u32 = 0;
const ESPACIO_PERMISOS: u32 = 1;
const HVM_PONER: u64 = 0;
const HVM_LEER: u64 = 1;
const PARAM_AVISO: u32 = 0;
const PARAM_ALMACEN_PFN: u32 = 1;
const PARAM_ALMACEN_PUERTO: u32 = 2;
/// Tipo «vector» en los bits 63:56 de `HVM_PARAM_CALLBACK_IRQ`.
const AVISO_POR_VECTOR: u64 = 2 << 56;
const EVENTOS_CERRAR: u64 = 3;
const EVENTOS_ENVIAR: u64 = 4;
const EVENTOS_ABRIR: u64 = 6;
const EVENTOS_DESTAPAR: u64 = 9;

/// En `shared_info` (x86_64): `vcpu_info[0]` en 0 (pendiente en 0, selector en
/// 8, su reloj en 32), los sucesos pendientes en 2048 y los tapados en 2560.
const SELECTOR: usize = 8;
const RELOJ_VCPU: usize = 32;
const PENDIENTES: usize = 2048;
const TAPADOS: usize = 2560;
const PUERTOS: u32 = 64 * 64;
pub const MAX_MARCOS_PERMISOS: usize = 32;
const MAX_PUERTOS_ABIERTOS: usize = 256;

#[repr(C)]
struct AgregarAMapa {
    dominio: u16,
    cantidad: u16,
    espacio: u32,
    indice: u64,
    gpfn: u64,
}

#[repr(C)]
struct Parametro {
    dominio: u16,
    relleno: u16,
    indice: u32,
    valor: u64,
}

#[repr(C)]
struct PuertoSinConectar {
    dominio: u16,
    remoto: u16,
    puerto: u32,
}

/// Física de la página `shared_info`; 0, sin poner.
static COMPARTIDA: AtomicU64 = AtomicU64::new(0);
static PAGINA_COMPARTIDA: Una<DirFisica> = Una::new();
static MARCOS: Candado<Option<(DirFisica, usize)>> = Candado::new(None);
static VECTOR: Una<u8> = Una::new();
static PUERTOS_ABIERTOS: Candado<Vec<(u32, Arc<InterrupcionUsuario>)>> = Candado::new(Vec::new());

macro_rules! hipercall {
    ($nombre:ident, $numero:literal) => {
        /// # Seguridad
        /// Con la página de hiperllamadas puesta, y los argumentos que pide esa
        /// hiperllamada (los punteros, a memoria del núcleo viva).
        unsafe fn $nombre(a: u64, b: u64) -> i64 {
            let resultado: i64;
            // SEGURIDAD: cada entrada de la página ocupa 32 bytes; argumentos en
            // RDI y RSI, resultado en RAX; el anfitrión puede ensuciar los de
            // argumentos.
            unsafe {
                core::arch::asm!(
                    concat!("call {pagina} + 32*", $numero),
                    pagina = sym super::nuvarok_anfitrion_pagina,
                    inout("rdi") a => _,
                    inout("rsi") b => _,
                    lateout("rax") resultado,
                    lateout("rdx") _,
                    lateout("r10") _,
                    lateout("r8") _,
                    lateout("rcx") _,
                    lateout("r9") _,
                    lateout("r11") _,
                );
            }
            resultado
        }
    };
}

hipercall!(memoria_op, 12);
hipercall!(eventos_op, 32);
hipercall!(hvm_op, 34);

/// Página de hiperllamadas y `shared_info`. Repetible (al volver de S3 hay que
/// repetirlo).
fn preparar() -> Result<(), Error> {
    if super::tipo() != Tipo::Xen {
        return Err(Error::NoSoportado);
    }
    // Hoja base + 2: EAX, cuántas páginas de hiperllamadas; EBX, el MSR donde
    // se escribe la dirección física de cada una.
    let hoja = super::hoja(2).ok_or(Error::NoSoportado)?;
    let codigo = super::pagina_hiperllamadas().ok_or(Error::Interno)?;
    msr::escribir(0, hoja.ebx, codigo.0)?;

    let compartida = match PAGINA_COMPARTIDA.intentar_obtener() {
        Some(p) => *p,
        None => {
            let (p, _) = super::pagina_para_anfitrion()?;
            let _ = PAGINA_COMPARTIDA.iniciar(p);
            PAGINA_COMPARTIDA.intentar_obtener().copied().ok_or(Error::EstadoIncorrecto)?
        }
    };
    agregar_a_mapa(ESPACIO_SHARED_INFO, 0, compartida)?;
    COMPARTIDA.store(compartida.0, Ordering::Release);
    Ok(())
}

fn agregar_a_mapa(espacio: u32, indice: u64, pagina: DirFisica) -> Result<(), Error> {
    let pedido = AgregarAMapa { dominio: DOMINIO_PROPIO, cantidad: 0, espacio, indice, gpfn: pagina.0 / PAGINA };
    // SEGURIDAD: la página está puesta; `pedido` vive hasta que vuelve.
    let r = unsafe { memoria_op(MEM_AGREGAR_A_MAPA, &raw const pedido as u64) };
    if r != 0 {
        crate::error!("anfitrión: Xen no puso la página {} del espacio {} ({})", indice, espacio, r);
        return Err(Error::Hardware);
    }
    Ok(())
}

fn compartida() -> Option<*mut u8> {
    let fisica = COMPARTIDA.load(Ordering::Acquire);
    (fisica != 0).then(|| memoria::fisica_a_virtual(DirFisica(fisica)))
}

pub(super) fn iniciar_reloj() -> bool {
    preparar().is_ok()
}

/// La estructura `pvclock` de la CPU virtual 0.
pub(super) fn pvclock() -> Option<*const u8> {
    // SEGURIDAD: dentro de la primera `vcpu_info` de la página.
    compartida().map(|p| unsafe { p.add(RELOJ_VCPU) }.cast_const())
}

/// Sucesos de 64 bits de `shared_info`.
///
/// # Seguridad
/// `base` es `shared_info` y `desplazamiento`, múltiplo de 8 dentro de ella.
unsafe fn palabra<'a>(base: *mut u8, desplazamiento: usize) -> &'a AtomicU64 {
    // SEGURIDAD: lo exige esta función; la página no se libera y el anfitrión
    // la cambia con operaciones atómicas.
    unsafe { &*base.add(desplazamiento).cast::<AtomicU64>() }
}

fn repartir(puerto: u32) {
    let interrupcion = PUERTOS_ABIERTOS.lock().iter().find(|(p, _)| *p == puerto).map(|(_, i)| i.clone());
    if let Some(i) = interrupcion {
        i.disparar();
    }
}

fn atender(_: &mut MarcoInterrupcion, _: usize) {
    let Some(base) = compartida() else { return };
    // SEGURIDAD: el byte 0 es `evtchn_upcall_pending` de la CPU virtual 0.
    unsafe { &*base.cast::<AtomicU8>() }.store(0, Ordering::Release);
    // SEGURIDAD: el selector está en el byte 8.
    let mut selector = unsafe { palabra(base, SELECTOR) }.swap(0, Ordering::AcqRel);
    while selector != 0 {
        let i = selector.trailing_zeros() as usize;
        selector &= selector - 1;
        // SEGURIDAD: 64 palabras de pendientes y 64 de tapados.
        let (pendientes, tapados) = unsafe { (palabra(base, PENDIENTES + i * 8), palabra(base, TAPADOS + i * 8)) };
        let mut vivos = pendientes.load(Ordering::Acquire) & !tapados.load(Ordering::Acquire);
        while vivos != 0 {
            let bit = vivos.trailing_zeros();
            vivos &= vivos - 1;
            pendientes.fetch_and(!(1u64 << bit), Ordering::AcqRel);
            repartir(i as u32 * 64 + bit);
        }
    }
}

/// Deja Xen listo para XenStore: hiperllamadas, `shared_info` y el vector por el
/// que avisa. Se repite al volver de S3 y si el servicio vuelve a arrancar.
pub fn iniciar() -> Result<(), Error> {
    preparar()?;
    let vector = match VECTOR.intentar_obtener() {
        Some(v) => *v,
        None => {
            let v = interrupciones::reservar_vector()?;
            interrupciones::registrar(v, atender, 0)?;
            let _ = VECTOR.iniciar(v);
            v
        }
    };
    let viejos = core::mem::take(&mut *PUERTOS_ABIERTOS.lock());
    for (puerto, _) in &viejos {
        cerrar_en_xen(*puerto);
    }
    drop(viejos);
    let pedido = Parametro { dominio: DOMINIO_PROPIO, relleno: 0, indice: PARAM_AVISO, valor: AVISO_POR_VECTOR | u64::from(vector) };
    // SEGURIDAD: la página está puesta; `pedido` vive hasta que vuelve.
    let r = unsafe { hvm_op(HVM_PONER, &raw const pedido as u64) };
    if r != 0 {
        crate::error!("anfitrión: Xen no acepta avisar por vector ({})", r);
        return Err(Error::NoSoportado);
    }
    Ok(())
}

fn leer_parametro(indice: u32) -> Result<u64, Error> {
    let mut pedido = Parametro { dominio: DOMINIO_PROPIO, relleno: 0, indice, valor: 0 };
    // SEGURIDAD: la página está puesta; el anfitrión escribe `valor` en `pedido`.
    let r = unsafe { hvm_op(HVM_LEER, &raw mut pedido as u64) };
    // SEGURIDAD: lectura de una variable local que el anfitrión pudo cambiar.
    let valor = unsafe { (&raw const pedido.valor).read_volatile() };
    if r != 0 { Err(Error::Hardware) } else { Ok(valor) }
}

fn cerrar_en_xen(puerto: u32) {
    let pedido = puerto;
    // SEGURIDAD: `evtchn_close` es un `u32`.
    let r = unsafe { eventos_op(EVENTOS_CERRAR, &raw const pedido as u64) };
    if r != 0 {
        crate::aviso!("anfitrión: Xen no cerró el puerto de sucesos {} ({})", puerto, r);
    }
}

/// Apunta la interrupción de `puerto` y lo destapa.
fn atar(puerto: u32) -> Result<Arc<InterrupcionUsuario>, Error> {
    let base = compartida().ok_or(Error::EstadoIncorrecto)?;
    if puerto >= PUERTOS {
        return Err(Error::Hardware);
    }
    let interrupcion = InterrupcionUsuario::del_anfitrion(puerto);
    {
        let mut abiertos = PUERTOS_ABIERTOS.lock();
        abiertos.retain(|(p, _)| *p != puerto);
        if abiertos.len() >= MAX_PUERTOS_ABIERTOS {
            return Err(Error::SinRecursos);
        }
        abiertos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        abiertos.push((puerto, interrupcion.clone()));
    }
    // SEGURIDAD: palabra de tapados del puerto, ya acotado.
    unsafe { palabra(base, TAPADOS + (puerto as usize / 64) * 8) }.fetch_and(!(1u64 << (puerto % 64)), Ordering::AcqRel);
    let pedido = puerto;
    // SEGURIDAD: `evtchn_unmask` es un `u32`.
    unsafe { eventos_op(EVENTOS_DESTAPAR, &raw const pedido as u64) };
    Ok(interrupcion)
}

/// Abre un puerto para que el dominio `remoto` se conecte.
pub fn abrir_puerto(remoto: u16) -> Result<(Arc<InterrupcionUsuario>, u32), Error> {
    if VECTOR.intentar_obtener().is_none() {
        return Err(Error::EstadoIncorrecto);
    }
    let mut pedido = PuertoSinConectar { dominio: DOMINIO_PROPIO, remoto, puerto: 0 };
    // SEGURIDAD: la página está puesta; el anfitrión escribe `puerto`.
    let r = unsafe { eventos_op(EVENTOS_ABRIR, &raw mut pedido as u64) };
    if r != 0 {
        crate::error!("anfitrión: Xen no abrió un puerto de sucesos para el dominio {} ({})", remoto, r);
        return Err(Error::SinRecursos);
    }
    // SEGURIDAD: lectura de una variable local que el anfitrión escribió.
    let puerto = unsafe { (&raw const pedido.puerto).read_volatile() };
    match atar(puerto) {
        Ok(i) => Ok((i, puerto)),
        Err(e) => {
            cerrar_en_xen(puerto);
            Err(e)
        }
    }
}

pub fn cerrar(puerto: u32) -> Result<(), Error> {
    let quitada = {
        let mut abiertos = PUERTOS_ABIERTOS.lock();
        let i = abiertos.iter().position(|(p, _)| *p == puerto).ok_or(Error::NoEncontrado)?;
        abiertos.swap_remove(i)
    };
    drop(quitada);
    cerrar_en_xen(puerto);
    Ok(())
}

pub fn notificar(puerto: u32) -> Result<(), Error> {
    if !PUERTOS_ABIERTOS.lock().iter().any(|(p, _)| *p == puerto) {
        return Err(Error::NoEncontrado);
    }
    let pedido = puerto;
    // SEGURIDAD: `evtchn_send` es un `u32`.
    let r = unsafe { eventos_op(EVENTOS_ENVIAR, &raw const pedido as u64) };
    if r != 0 { Err(Error::Hardware) } else { Ok(()) }
}

/// El anillo de XenStore (su página) y el puerto por el que se avisa.
pub fn almacen() -> Result<(DirFisica, Arc<InterrupcionUsuario>, u32), Error> {
    if VECTOR.intentar_obtener().is_none() {
        return Err(Error::EstadoIncorrecto);
    }
    let pfn = leer_parametro(PARAM_ALMACEN_PFN)?;
    let puerto = u32::try_from(leer_parametro(PARAM_ALMACEN_PUERTO)?).map_err(|_| Error::Hardware)?;
    if pfn == 0 || puerto == 0 {
        return Err(Error::NoEncontrado);
    }
    let pagina = DirFisica(pfn.checked_mul(PAGINA).ok_or(Error::Hardware)?);
    Ok((pagina, atar(puerto)?, puerto))
}

/// `marcos` páginas de la tabla de permisos (versión 1), contiguas y puestas.
/// Las primeras vez fija cuántas quedan; después no se puede pedir más.
pub fn tabla(marcos: usize) -> Result<(DirFisica, usize), Error> {
    if COMPARTIDA.load(Ordering::Acquire) == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    if marcos == 0 || marcos > MAX_MARCOS_PERMISOS {
        return Err(Error::FueraDeRango);
    }
    let reservada = *MARCOS.lock();
    let (base, cuantos) = match reservada {
        Some((base, cuantos)) => (base, cuantos.min(marcos)),
        None => {
            let base = memoria::fisica::reservar_contiguas(marcos, Zona::Normal, PAGINA)?;
            // SEGURIDAD: páginas recién reservadas, en el mapa directo.
            unsafe { core::ptr::write_bytes(memoria::fisica_a_virtual(base), 0, marcos * PAGINA as usize) };
            *MARCOS.lock() = Some((base, marcos));
            (base, marcos)
        }
    };
    for i in 0..cuantos {
        agregar_a_mapa(ESPACIO_PERMISOS, i as u64, DirFisica(base.0 + i as u64 * PAGINA))?;
    }
    Ok((base, cuantos))
}

/// Puertos del protocolo para desenchufar los aparatos emulados
/// (`hvm-emulated-unplug`): los atiende el aparato de la plataforma de Xen.
const PUERTO_MAGIA: u16 = 0x10;
const PUERTO_PRODUCTO: u16 = 0x12;
const MAGIA_PRESENTE: u16 = 0x49d2;
const MAGIA_VETADO: u16 = 0xd249;
/// El número reservado para controladores aún sin publicar.
const PRODUCTO: u16 = 0xffff;
const VERSION_PROPIA: u32 = 1;
/// Discos IDE y SCSI, redes y discos NVMe.
const EMULADOS: u16 = 1 << 0 | 1 << 1 | 1 << 3;

/// Quita los discos y las redes emulados: quedan los paravirtuales, que manejan
/// `xen-blkfront` y `xen-netfront`. Sin eso, cada disco se vería dos veces.
pub fn desenchufar_emulados() {
    // SEGURIDAD: en un huésped de Xen estos puertos son del protocolo; si no
    // contesta su magia no se escribe nada.
    unsafe {
        if registros::entrada_puerto_16(PUERTO_MAGIA) != MAGIA_PRESENTE {
            return;
        }
        if registros::entrada_puerto_8(PUERTO_PRODUCTO) != 0 {
            registros::salida_puerto_16(PUERTO_PRODUCTO, PRODUCTO);
            registros::salida_puerto_32(PUERTO_MAGIA, VERSION_PROPIA);
            if registros::entrada_puerto_16(PUERTO_MAGIA) == MAGIA_VETADO {
                crate::aviso!("anfitrión: Xen veta estos controladores; se usan los aparatos emulados");
                return;
            }
        }
        registros::salida_puerto_16(PUERTO_MAGIA, EMULADOS);
    }
    crate::info!("anfitrión: aparatos emulados de Xen desenchufados (discos y redes)");
}

// --- El globo ---------------------------------------------------------------------

const MEM_REDUCIR: u64 = 1;
const MEM_POBLAR: u64 = 6;
/// Lo más que se presta, en bloques (cada uno, de hasta 256 páginas).
const MAX_PRESTADOS: usize = 1 << 16;
const MAX_PAGINAS_DE_BLOQUE: usize = 256;

/// `struct xen_memory_reservation`.
#[repr(C)]
struct Reserva {
    inicio: *mut u64,
    cantidad: u64,
    orden: u32,
    banderas: u32,
    dominio: u16,
    relleno: [u16; 3],
}

/// Las páginas que Xen tiene: fijadas mientras no vuelvan, para que el núcleo no
/// las reparta aunque muera quien las prestó.
static PRESTADAS: Candado<Vec<Option<Fijacion>>> = Candado::new(Vec::new());

/// Hace la operación de memoria sobre esas páginas; devuelve cuántas hizo.
fn reservar(operacion: u64, marcos: &mut [u64]) -> usize {
    let reserva = Reserva {
        inicio: marcos.as_mut_ptr(),
        cantidad: marcos.len() as u64,
        orden: 0,
        banderas: 0,
        dominio: DOMINIO_PROPIO,
        relleno: [0; 3],
    };
    // SEGURIDAD: la página de hiperllamadas está puesta (lo comprueba quien
    // llama); la estructura y la lista viven durante la llamada.
    let hechas = unsafe { memoria_op(operacion, &reserva as *const Reserva as u64) };
    usize::try_from(hechas).unwrap_or(0).min(marcos.len())
}

fn marcos_de(fijacion: &Fijacion) -> Result<Vec<u64>, Error> {
    let mut marcos = Vec::new();
    marcos.try_reserve_exact(fijacion.paginas().len()).map_err(|_| Error::SinMemoria)?;
    marcos.extend(fijacion.paginas().iter().map(|d| d.0 / PAGINA));
    Ok(marcos)
}

/// Le entrega a Xen las páginas fijadas y devuelve con qué pedirlas de vuelta.
pub fn prestar(fijacion: Fijacion) -> Result<u64, Error> {
    if COMPARTIDA.load(Ordering::Acquire) == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    if fijacion.paginas().len() > MAX_PAGINAS_DE_BLOQUE {
        return Err(Error::FueraDeRango);
    }
    let mut marcos = marcos_de(&fijacion)?;
    // El candado se tiene durante todo el préstamo: el lugar es de quien lo busca.
    let mut prestadas = PRESTADAS.lock();
    let lugar = match prestadas.iter().position(Option::is_none) {
        Some(i) => i,
        None if prestadas.len() < MAX_PRESTADOS => {
            prestadas.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            prestadas.push(None);
            prestadas.len() - 1
        }
        None => return Err(Error::SinMemoria),
    };
    let hechas = reservar(MEM_REDUCIR, &mut marcos);
    let todas = hechas == marcos.len();
    if !todas && reservar(MEM_POBLAR, &mut marcos[..hechas]) == hechas {
        return Err(Error::NoSoportado);
    }
    // Si algo quedó en manos de Xen, el bloque entero se conserva.
    prestadas[lugar] = Some(fijacion);
    if todas { Ok(lugar as u64) } else { Err(Error::Interno) }
}

/// Pide de vuelta un bloque prestado.
pub fn recuperar(id: u64) -> Result<(), Error> {
    let lugar = usize::try_from(id).map_err(|_| Error::ArgumentoInvalido)?;
    let fijacion = PRESTADAS.lock().get_mut(lugar).and_then(Option::take).ok_or(Error::ArgumentoInvalido)?;
    if marcos_de(&fijacion).is_ok_and(|mut m| reservar(MEM_POBLAR, &mut m) == m.len()) {
        // Se suelta aquí, sin el candado.
        return Ok(());
    }
    PRESTADAS.lock()[lugar] = Some(fijacion);
    Err(Error::SinMemoria)
}
