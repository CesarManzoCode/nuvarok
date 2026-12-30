//! El escritorio (punto 20, D-015 y D-019): de lo que parece un HTML crudo a un
//! mosaico con efectos, todo lo decide la configuración y se aplica al momento.
//! Aquí está la lógica, que `inicio` prueba sin tocar la pantalla; el programa
//! es `main.rs`. Declaración: `docs/declaraciones/escritorio.md`.

#![no_std]

extern crate alloc;

pub mod atajos;
pub mod capas;
pub mod cerrojo;
pub mod compositor;
pub mod consola;
pub mod cursor;
pub mod dano;
pub mod estilo;
pub mod extras;
pub mod gestor;
pub mod indicador_bluetooth;
pub mod mosaico;
pub mod paneles;
pub mod pantalla;
pub mod plano;
pub mod principal;
mod indicador_modem;
mod indicador_wifi;
pub mod tono;

pub use dibujo;
pub use entorno;
