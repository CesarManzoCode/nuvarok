//! Aparatos virtuales y monitor de máquinas virtuales de modo usuario: con
//! esta biblioteca cualquier programa arma una máquina virtual completa (una
//! PC) sobre las máquinas y procesadores virtuales del núcleo.
//! Declaración: `docs/declaraciones/maquinas.md`.
//!
//! # Uso
//! ```ignore
//! let maquina = Maquina::nueva(Configuracion {
//!     recurso,                       // TipoRecurso::Virtualizacion
//!     memoria: 256 << 20,
//!     procesadores: 2,
//!     arranque: Arranque::BzImage { imagen, ordenes, initrd },
//!     reiniciar_ante_triple_fallo: false,
//! })?;
//! // Aparatos propios o PCI: maquina.bus(), maquina.memoria(),
//! // maquina.mensajes(), maquina.linea(gsi).
//! maquina.correr()?;
//! let estado = maquina.esperar(10_000);
//! ```

#![no_std]

extern crate alloc;

pub mod interfaz;
pub mod monitor;
pub mod pci;
pub mod plataforma;
pub mod virtio;

pub use monitor::{Configuracion, Contadores, ErrorMaquina, Estado, Maquina};
pub use plataforma::carga::Arranque;
pub use plataforma::mapa;
