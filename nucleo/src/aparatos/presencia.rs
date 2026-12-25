//! Avisos de aparatos a modo usuario.
//!
//! El núcleo no decide nada sobre aparatos que aparecen o desaparecen: los suma
//! a su registro o los da por idos (`caliente`) y lo avisa. Quien tenga el
//! recurso `Aparatos` suscribe un puerto con `AparatoEventos` y recibe un
//! paquete `paquete::APARATO` por cada cambio (ver
//! `comun::llamadas::evento_aparato`); la política (nombres, qué manejador toma
//! qué, qué hacer cuando algo se va) es de modo usuario.
//!
//! # Orden de candados
//! `avisar` (`SUSCRIPCIONES` → candados internos de cada puerto) nunca se llama
//! con el estado de una función ni otro candado giratorio tomado. Con la
//! topología tomada (un cerrojo, que duerme) sí.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::{Error, Paquete, paquete};

use super::pci::Direccion;
use crate::objetos::{Objeto, Puerto};
use crate::sinc::Candado;

/// Suscripciones como mucho.
pub const MAX_SUSCRIPCIONES: usize = 64;

struct Suscripcion {
    puerto: Arc<Puerto>,
    clave: u64,
}

static SUSCRIPCIONES: Candado<Vec<Suscripcion>> = Candado::new(Vec::new());
static GENERACION: AtomicU64 = AtomicU64::new(0);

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
