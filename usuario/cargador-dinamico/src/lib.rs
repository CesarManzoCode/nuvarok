//! Cargador dinámico de Nuvarok: la parte que usan otros programas.
//!
//! - `elf_dinamico`: lectura de la parte dinámica de un ELF x86-64
//!   (`PT_INTERP`, `PT_DYNAMIC`, `PT_TLS`, `PT_GNU_RELRO`, tablas de
//!   símbolos con sus tablas de dispersión, reubicaciones con sumando,
//!   iniciadores y finalizadores). La usan el ejecutable del cargador y el
//!   lanzador.
//! - `lanzar`: arranca un programa en un proceso nuevo. Si el programa pide
//!   intérprete (`PT_INTERP`), el núcleo carga el intérprete (este cargador)
//!   con `ProcesoCargar` y el programa y sus bibliotecas viajan como memorias
//!   en el mensaje inicial; si no, el núcleo carga el programa mismo.
//!
//! El ejecutable `cargador-dinamico` (`main.rs`) es el que corre dentro del
//! proceso del programa. Declaración: `docs/declaraciones/cargador-dinamico.md`.

#![no_std]

extern crate alloc;

pub mod elf_dinamico;
pub mod lanzar;
