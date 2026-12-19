//! Virtualización con SVM (AMD-V): máquinas virtuales y procesadores
//! virtuales para los programas (declaración `virtualizacion`, I-015).
//!
//! La base solo reparte el procesador y la memoria al invitado: entra y sale
//! de él, llena su memoria con objetos de memoria fijados, inyecta los
//! eventos que le piden y entrega como paquetes las escrituras a trampas.
//! Todo lo que es un aparato (APIC, puertos, discos, CPUID, MSR) lo emula el
//! programa que corre la máquina, en modo usuario.
//!
//! - `svm`: el hardware en bruto (VMCB, códigos, entrada y salida en ensamblador).
//! - `activacion`: detección, habilitación por CPU, ASID y mapa de puertos.
//! - `npt`: la tabla de páginas anidada.
//! - `maquina`: el objeto `Maquina` (memoria del invitado y trampas).
//! - `procesador`: el objeto `ProcesadorVirtual` (ciclo de ejecución y estado).
//! - `decodificar`: las escrituras a MMIO que el núcleo entrega sin salir al usuario.
//! - `interfaz`: números y estructuras de la frontera con los programas.

mod activacion;
mod decodificar;
pub mod interfaz;
mod maquina;
mod npt;
mod procesador;
mod svm;

pub use activacion::{Soporte, disponible, iniciar_cpu, soporte};
pub use maquina::Maquina;
pub use procesador::ProcesadorVirtual;
