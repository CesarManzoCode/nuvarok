//! Lo común de las gráficas de Intel desde la generación 9 hasta Xe3: la
//! memoria (GGTT y PPGTT), la pantalla (tuberías, planos, puertos, DisplayPort
//! y HDMI), los motores (copias, dibujo y cómputo, por execlists o por el GuC)
//! y el controlador de la familia `video`. Cada módulo pone su chip y su
//! `Plataforma` (PLL y PHY). Declaración: `docs/declaraciones/intel-graficas.md`.

#![no_std]

extern crate alloc;

pub mod audio;
pub mod cache;
pub mod chip;
mod codec;
pub mod computo;
pub mod conectores;
pub mod contexto;
pub mod controlador_video;
pub mod dibujo;
pub mod dmc;
pub mod energia;
pub mod enchufe;
pub mod estado;
pub mod firmware;
pub mod gsc;
pub mod gt;
pub mod guc;
pub mod marcas;
pub mod memoria;
pub mod mmio;
pub mod motor;
pub mod panel;
pub mod planos;
pub mod plataforma;
pub mod ppgtt;
pub mod pozos;
pub mod remedios;
pub mod salida;
pub mod salidas;
pub mod sombreadores;
pub mod tiempos;
mod trabajos;
pub mod uc;

pub use chip::{Chip, Familia};
pub use controlador_video::iniciar;
pub use mmio::Mmio;
pub use plataforma::{Plataforma, RelojFijo, indice_nivel};
