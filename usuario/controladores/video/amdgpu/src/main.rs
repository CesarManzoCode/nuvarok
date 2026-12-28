//! Módulo de las gráficas AMD Radeon. Hoy maneja la integrada Cezanne (GFX 9.3,
//! DCN 2.1). Declaración: `docs/declaraciones/ctl-video-amdgpu.md`.
//!
//! Cada bloque del hardware tiene su carpeta y, dentro, un archivo o una carpeta
//! por versión, porque AMD los combina de distinta forma en cada chip:
//!
//! | Carpeta | Bloque |
//! |---|---|
//! | `dcn` | pantalla: conectores, señal, planos, sonido por el cable |
//! | `gfx` | gráficos y cómputo: motor, aceleración 2D y dibujo |
//! | `sdma` | copias |
//! | `gmc` | memoria: concentradores, GART y espacios de clientes |
//! | `psp` | seguridad: carga el microcódigo |
//! | `smu` | energía, relojes y temperatura |
//! | `ih` | interrupciones |
//!
//! Lo que no es de una versión: `base` (aparato, tabla de descubrimiento, BIOS,
//! memoria), `atom` (el BIOS de video), `gpu` (junta los bloques de un chip:
//! arranque, anillos, cuelgues), `arranque` (las etapas) y `controlador_video` (lo
//! que ve el servicio).

#![no_std]
#![no_main]
// Los bloques describen el hardware entero, no solo lo que hoy se llama.
#![allow(dead_code)]

extern crate alloc;

mod arranque;
// El intérprete del BIOS de video lo comparten las AMD.
pub(crate) use ::atom;
mod base;
mod controlador_video;
mod dcn;
mod enlace;
mod gfx;
mod gmc;
mod gpu;
mod ih;
mod interfaz;
mod psp;
mod sdma;
mod smu;

use controlador::Regla;
use controlador::familias::video::Video;

controlador::modulo! {
    nombre: "ctl-video-amdgpu",
    familia: Video,
    reglas: &[Regla::pci(base::aparato::AMD, base::aparato::CEZANNE)],
    firmware: &["amdgpu/green_sardine_*.bin"],
    iniciar: controlador_video::iniciar,
}
