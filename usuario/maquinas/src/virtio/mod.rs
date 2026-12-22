//! Aparatos virtio 1.2 para máquinas virtuales, sobre PCI. Declaración:
//! `docs/declaraciones/virtio.md`.
//!
//! - `transporte`: virtio sobre PCI; `Modelo` es cada tipo de aparato.
//! - `cola`: colas divididas y empaquetadas.
//! - `bloque`, `red` (con `enlace`: conmutador entre máquinas y salida al
//!   servicio `red`), `consola`, `entropia`, `globo`, `entrada`, `video` y
//!   `vsock`.
//!
//! Sistema de archivos (virtio-fs) no hay: su protocolo (FUSE) trabaja con
//! nodos que siguen vivos al renombrarse o borrarse, y el servicio `archivos`
//! trabaja con rutas; no se puede dar completo y correcto.

use alloc::string::String;
use core::fmt;

use crate::interfaz::FueraDeMemoria;

pub mod bloque;
pub mod cola;
pub mod consola;
pub mod enlace;
pub mod entrada;
pub mod entropia;
pub mod globo;
pub mod red;
pub mod transporte;
pub mod video;
pub mod vsock;

pub use transporte::{Colas, Modelo, Pendiente, Registro, Transporte};

/// Algo que el conductor hizo y el aparato no puede atender; lo deja pidiendo
/// reinicio con este texto como causa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Falla(pub String);

impl Falla {
    pub fn nueva(texto: impl Into<String>) -> Falla {
        Falla(texto.into())
    }
}

impl fmt::Display for Falla {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<FueraDeMemoria> for Falla {
    fn from(e: FueraDeMemoria) -> Falla {
        Falla(alloc::format!("acceso fuera de la memoria del invitado: {} bytes en {:#x}", e.largo, e.direccion))
    }
}
