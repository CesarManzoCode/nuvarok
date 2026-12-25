//! Intel VT-x (VMX) con tablas de páginas extendidas (EPT).
//!
//! - `vmx`: el hardware en bruto (MSR, campos del VMCS, controles,
//!   instrucciones, entrada y salida en ensamblador).
//! - `activacion`: detección y operación VMX en cada CPU.
//! - `ept`: la tabla de páginas extendida.
//! - `estado`: el estado del invitado y su paso por el VMCS.
//! - `procesador`: el procesador virtual sobre un VMCS.
//! - `salidas`: traducción de las salidas al formato de la interfaz.
//! - `recorrido`: lectura de una instrucción por las tablas del invitado.
//! - `volcado`: el VMCS completo cuando una entrada falla.

mod activacion;
pub mod ept;
mod estado;
mod procesador;
mod recorrido;
mod salidas;
mod vmx;
mod volcado;

pub use activacion::{Soporte, anunciada, apagar_cpu, iniciar_cpu, reanudar_cpu, soporte, suspender_cpu};
pub use procesador::crear_respaldo;
