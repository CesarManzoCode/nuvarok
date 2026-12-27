//! Lo común de las gráficas de Intel desde la generación 9 hasta Xe2: la
//! memoria (GGTT), la pantalla (tuberías, planos, puertos, DisplayPort y HDMI)
//! y el controlador de la familia `video`. Cada módulo pone su chip y su
//! `Plataforma` (PLL y PHY). Declaración: `docs/declaraciones/intel-graficas.md`.

#![no_std]

extern crate alloc;

pub mod audio;
pub mod chip;
pub mod color;
pub mod conectores;
pub mod controlador_video;
pub mod demanda;
pub mod dmc;
pub mod dp2;
pub mod dsc;
pub mod energia;
pub mod enchufe;
pub mod estado;
pub mod firmware;
pub mod irq;
pub mod marcas;
pub mod memoria;
pub mod mmio;
pub mod motor;
pub mod panel;
pub mod paquetes;
pub mod pcon;
pub mod planos;
pub mod plataforma;
pub mod psr;
pub mod ppgtt;
pub mod pozos;
pub mod salida;
pub mod salidas;
pub mod tiempos;
mod trabajos;
pub mod vrr;

pub use chip::{Chip, Familia};
pub use controlador_video::iniciar;
pub use mmio::Mmio;
pub use plataforma::{Plataforma, RelojFijo, indice_nivel};
