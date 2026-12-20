//! Cargador dinámico de Nuvarok: la parte que usan otros programas.
//!
//! - `elf_dinamico`: lectura de la parte dinámica de un ELF x86-64
//!   (`PT_INTERP`, `PT_DYNAMIC`, `PT_TLS`, `PT_GNU_RELRO`, tablas de
//!   símbolos con sus tablas de dispersión, reubicaciones con sumando,
//!   iniciadores y finalizadores). La usa el ejecutable del cargador.
//!
//! Un programa que pide este cargador como intérprete (`PT_INTERP`) se
//! arranca con `biblioteca::lanzar`, el mecanismo único de carga: el núcleo
//! carga este cargador con `ProcesoCargar` y el programa y sus bibliotecas
//! viajan como memorias en el mensaje inicial.
//!
//! El ejecutable `cargador-dinamico` (`main.rs`) es el que corre dentro del
//! proceso del programa. Declaración: `docs/declaraciones/cargador-dinamico.md`.

#![no_std]

extern crate alloc;

pub mod elf_dinamico;
