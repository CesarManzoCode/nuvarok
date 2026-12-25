//! AMD-V (SVM) con tablas de páginas anidadas.
//!
//! - `svm`: el hardware en bruto (VMCB, entrada y salida en ensamblador).
//! - `activacion`: detección, habilitación por CPU y mapa de puertos.
//! - `npt`: la tabla de páginas anidada.
//! - `procesador`: el procesador virtual sobre una VMCB.

mod activacion;
pub mod npt;
mod procesador;
mod svm;

pub use activacion::{Soporte, iniciar_cpu, soporte};
pub use procesador::crear_respaldo;
