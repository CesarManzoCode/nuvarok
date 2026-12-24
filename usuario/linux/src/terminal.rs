//! Terminales de Linux: la disciplina de línea, la terminal de control y los
//! dos lados que la usan (`consola`: la terminal de Nuvarok; `pty`: otro
//! programa de Linux), y la puerta a la terminal de Nuvarok (`nuvarok`).
//!
//! Declaración: `docs/declaraciones/linux-terminal.md`.

mod abi;
pub mod consola;
pub mod linea;
pub mod nuvarok;
pub mod pty;

pub use linea::Terminal;
