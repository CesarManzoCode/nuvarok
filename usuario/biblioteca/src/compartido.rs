//! Los estáticos de la biblioteca, uno solo por proceso.
//!
//! Un proceso puede tener varias copias de esta biblioteca: la del programa y
//! la de cada módulo de controlador que mapeó (`controlador::cargador`). El
//! asignador, los candados, las ranuras de hilo, la central de energía, la
//! página de tiempo y lo demás que guarda estado tienen que ser los mismos
//! para todas: lo que reserva un lado lo libera el otro, y dos copias de una
//! tabla de ranuras se pisarían en el mismo bloque de hilo.
//!
//! Por eso ningún archivo de la biblioteca declara estáticos con estado propio:
//! cada uno tiene su estructura `Propios`, aquí se juntan en `Estaticos`, y
//! todos llegan a ellos por `estaticos()`. En un programa el puntero apunta a
//! los suyos desde que se enlaza; en un módulo, su entrada lo cambia por el del
//! programa que lo cargó (`adoptar`) antes de que corra nada más de él.
//!
//! La forma de `Estaticos` es parte de la interfaz entre un programa y sus
//! módulos: la huella que se comprueba al cargar uno cubre este código.
//!
//! Dos cosas quedan aparte a propósito, porque son de cada copia:
//! `ASIGNADOR` (no guarda nada) y `hilo::HILOS_CREADOS` (cuántos hilos creó
//! esta copia, para saber si su código se puede quitar de la memoria).

use core::sync::atomic::{AtomicPtr, Ordering};

use crate::{anfitrion, avisos, dinamico, energia, hilo, medir, memoria, panico, tiempo};

pub(crate) struct Estaticos {
    pub(crate) anfitrion: anfitrion::Propios,
    pub(crate) avisos: avisos::Propios,
    pub(crate) dinamico: dinamico::Propios,
    pub(crate) energia: energia::Propios,
    pub(crate) hilo: hilo::Propios,
    pub(crate) medir: medir::Propios,
    pub(crate) memoria: memoria::Propios,
    pub(crate) panico: panico::Propios,
    pub(crate) tiempo: tiempo::Propios,
}

static PROPIOS: Estaticos = Estaticos {
    anfitrion: anfitrion::Propios::nuevos(),
    avisos: avisos::Propios::nuevos(),
    dinamico: dinamico::Propios::nuevos(),
    energia: energia::Propios::nuevos(),
    hilo: hilo::Propios::nuevos(),
    medir: medir::Propios::nuevos(),
    memoria: memoria::Propios::nuevos(),
    panico: panico::Propios::nuevos(),
    tiempo: tiempo::Propios::nuevos(),
};

static ACTUALES: AtomicPtr<Estaticos> = AtomicPtr::new((&raw const PROPIOS).cast_mut());

/// Los estáticos del proceso.
#[inline(always)]
pub(crate) fn estaticos() -> &'static Estaticos {
    // SEGURIDAD: el puntero nace apuntando a `PROPIOS` y solo lo cambia
    // `adoptar`, cuyo contrato exige otros `Estaticos` que vivan todo el
    // proceso. Todos sus campos se comparten entre hilos (`Sync`).
    unsafe { &*ACTUALES.load(Ordering::Relaxed) }
}

/// Dirección de los estáticos de este proceso, para dársela a un módulo.
pub fn direccion() -> *const () {
    ACTUALES.load(Ordering::Relaxed).cast_const().cast()
}

/// Hace que esta copia de la biblioteca use los estáticos de otra. La llama la
/// entrada de un módulo, y nadie más.
///
/// # Seguridad
/// `direccion` tiene que venir de `direccion()` en una copia de esta misma
/// biblioteca compilada del mismo código con el mismo compilador, del mismo
/// proceso y que no se quite de la memoria. Tiene que ser lo primero que corra
/// de esta copia: lo que ya hubiera reservado o tomado con los suyos se pierde.
pub unsafe fn adoptar(direccion: *const ()) {
    ACTUALES.store(direccion.cast::<Estaticos>().cast_mut(), Ordering::Relaxed);
}
