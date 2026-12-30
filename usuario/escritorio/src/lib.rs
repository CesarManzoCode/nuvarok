//! El escritorio (punto 20, D-015 y D-019): de lo que parece un HTML crudo a un
//! mosaico con efectos, todo lo decide la configuración y se aplica al momento.
//! Aquí está la lógica, que `inicio` prueba sin tocar la pantalla; el programa
//! es `main.rs`. Declaración: `docs/declaraciones/escritorio.md`.

#![no_std]

extern crate alloc;

pub mod acciones;
pub mod acomodos;
pub mod adornos;
pub mod animaciones;
pub mod atajos;
pub mod conducta;
pub mod control;
pub mod gestos;
pub mod grupos;
pub mod reglas;
mod barras;
pub mod capas;
pub mod cerrojo;
pub mod compositor;
pub mod consola;
pub mod cursor;
pub mod dano;
pub mod efectos;
pub mod estilo;
pub mod extras;
pub mod fondo;
pub mod gestor;
pub mod indicador_bluetooth;
pub mod mosaico;
pub mod avisos;
pub mod bloqueo;
pub mod inactividad;
pub mod indicador;
pub mod lamina;
pub mod lanzador;
pub mod medida;
pub mod salida;
pub mod widgets;
pub mod paneles;
pub mod pantalla;
pub mod plano;
pub mod principal;
pub mod sombreador;
mod indicador_modem;
mod indicador_wifi;
pub mod tono;

pub use dibujo;
pub use entorno;
