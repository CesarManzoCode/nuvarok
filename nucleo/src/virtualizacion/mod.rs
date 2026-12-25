//! Virtualización con AMD-V (SVM) o Intel VT-x (VMX): máquinas virtuales y
//! procesadores virtuales para los programas (declaración `virtualizacion`,
//! I-015, I-060).
//!
//! La base solo reparte el procesador y la memoria al invitado: entra y sale
//! de él, llena su memoria con objetos de memoria fijados, inyecta los
//! eventos que le piden y entrega como paquetes las escrituras a trampas.
//! Todo lo que es un aparato (APIC, puertos, discos, CPUID, MSR) lo emula el
//! programa que corre la máquina, en modo usuario.
//!
//! General:
//! - `activacion`: qué fabricante hay y habilitación por CPU.
//! - `maquina`: el objeto `Maquina` (memoria del invitado y trampas).
//! - `tabla`: la tabla anidada de una máquina, del fabricante que toque.
//! - `procesador`: el objeto `ProcesadorVirtual` (ciclo de ejecución y estado).
//! - `respaldo`: la interfaz que cumple cada fabricante y el estado común.
//! - `numeracion`: ASID o VPID de cada CPU.
//! - `anfitrion`: depuración y eventos del anfitrión alrededor del invitado.
//! - `decodificar`: las escrituras a MMIO que el núcleo entrega sin salir al usuario.
//! - `formatos`: códigos y formatos de la interfaz (los de SVM).
//! - `interfaz`: números y estructuras de la frontera con los programas.
//!
//! Del fabricante: `amd` (SVM y NPT) e `intel` (VT-x y EPT).

mod activacion;
mod amd;
mod anfitrion;
mod decodificar;
mod formatos;
mod intel;
pub mod interfaz;
mod maquina;
mod numeracion;
mod procesador;
mod respaldo;
mod tabla;

pub use activacion::{apagar_cpu, disponible, iniciar_cpu, reanudar_cpu, soporte, suspender_cpu};
pub use maquina::Maquina;
pub use procesador::ProcesadorVirtual;
