//! Módulo de las gráficas AMD Radeon desde Vega. Las integradas Renoir y Cezanne
//! (GFX 9.3, DCN 2.1) van enteras por `arranque`; las demás se reconocen por su
//! tabla de descubrimiento y van por `arranque_general`, que da pantalla. Declaración: `docs/declaraciones/ctl-video-amdgpu.md`.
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
//! | `vcn` | video comprimido: leer JPEG, H.264, H.265, VP9 y AV1; codificar H.264, H.265 y AV1 |
//!
//! Lo que no es de una versión: `base` (aparato, tabla de descubrimiento, BIOS,
//! memoria), `atom` (el BIOS de video), `gpu` (junta los bloques de un chip:
//! arranque, anillos, cuelgues), `arranque` y `arranque_general` (las etapas) y `controlador_video` (lo
//! que ve el servicio).

#![no_std]
#![no_main]
// Los bloques describen el hardware entero, no solo lo que hoy se llama.
#![allow(dead_code)]

extern crate alloc;

mod arranque;
mod arranque_general;
mod atom;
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
mod vcn;

use controlador::Regla;
use controlador::familias::video::Video;

controlador::modulo! {
    nombre: "ctl-video-amdgpu",
    familia: Video,
    reglas: &[
        Regla::pci(base::aparato::AMD, base::aparato::CEZANNE),
        Regla::pci(base::aparato::AMD, base::chips::BARCELO),
        Regla::pci(base::aparato::AMD, base::chips::RENOIR),
        Regla::pci(base::aparato::AMD, base::chips::LUCIENNE),
        // Las demás se reconocen por sus bloques, no por una lista de números:
        // toda gráfica AMD, con salida VGA o sin ella. Las anteriores a Vega y
        // lo desconocido lo rechaza `arranque_general` sin tocar la imagen.
        Regla::pci_fabricante(base::aparato::AMD).clase_pci(0x03, 0x00),
        Regla::pci_fabricante(base::aparato::AMD).clase_pci(0x03, 0x80),
    ],
    firmware: &["amdgpu/green_sardine_*.bin", "amdgpu/renoir_*.bin", "amdgpu/*_vcn.bin", "amdgpu/vcn_*.bin", "amdgpu/vega*_uvd.bin", "amdgpu/vega*_vce.bin"],
    iniciar: controlador_video::iniciar,
}
