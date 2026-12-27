//! Módulo de las gráficas integradas Intel de generación 4 a 8: G965 y G45,
//! Ironlake, Sandy Bridge, Ivy Bridge, Haswell, Broadwell, Bay Trail y Cherry
//! Trail/Braswell. Declaración: `docs/declaraciones/ctl-video-intel-gen4.md`.
//!
//! | Archivo o carpeta | Qué hace |
//! |---|---|
//! | `chip` | qué gráfica es y en qué se distingue de las demás |
//! | `mmio` | los registros del BAR 0 |
//! | `memoria` | la GGTT y los búferes |
//! | `pantalla` | conectores, relojes, modos, planos, panel, sonido por el cable |
//! | `motor` | anillos, execlists, espacios propios, copias, reinicio y energía |
//! | `controlador_video` | lo que ve el servicio `video` |

#![no_std]
#![no_main]
// Los archivos describen el hardware de cada generación, no solo lo que hoy se llama.
#![allow(dead_code)]

extern crate alloc;

mod chip;
mod codec;
mod controlador_video;
mod memoria;
mod mmio;
mod motor;
mod pantalla;

use controlador::Regla;
use controlador::familias::video::Video;

const INTEL: u16 = 0x8086;

/// Los identificadores de `chip::plataforma`.
const APARATOS: [u16; 120] = [
    0x2972, 0x2982, 0x2992, 0x29a2, 0x2a02, 0x2a12, 0x2a42, 0x2e02, 0x2e12, 0x2e22, 0x2e32, 0x2e42, 0x2e92,
    0x0042, 0x0046, 0x0102, 0x010a, 0x0112, 0x0122, 0x0106, 0x0116, 0x0126, 0x0152, 0x015a, 0x0162, 0x016a,
    0x0156, 0x0166, 0x0f30, 0x0f31, 0x0f32, 0x0f33, 0x22b0, 0x22b1, 0x22b2, 0x22b3, 0x0402, 0x0406, 0x040a,
    0x040b, 0x040e, 0x0412, 0x0416, 0x041a, 0x041b, 0x041e, 0x0422, 0x0426, 0x042a, 0x042b, 0x042e, 0x0a02,
    0x0a06, 0x0a0a, 0x0a0b, 0x0a0e, 0x0a12, 0x0a16, 0x0a1a, 0x0a1b, 0x0a1e, 0x0a22, 0x0a26, 0x0a2a, 0x0a2b,
    0x0a2e, 0x0c02, 0x0c06, 0x0c0a, 0x0c0b, 0x0c0e, 0x0c12, 0x0c16, 0x0c1a, 0x0c1b, 0x0c1e, 0x0c22, 0x0c26,
    0x0c2a, 0x0c2b, 0x0c2e, 0x0d02, 0x0d06, 0x0d0a, 0x0d0b, 0x0d0e, 0x0d12, 0x0d16, 0x0d1a, 0x0d1b, 0x0d1e,
    0x0d22, 0x0d26, 0x0d2a, 0x0d2b, 0x0d2e, 0x1602, 0x1606, 0x160a, 0x160b, 0x160d, 0x160e, 0x1612, 0x1616,
    0x161a, 0x161b, 0x161d, 0x161e, 0x1622, 0x1626, 0x162a, 0x162b, 0x162d, 0x162e, 0x1632, 0x1636, 0x163a,
    0x163b, 0x163d, 0x163e,
];

const fn reglas() -> [Regla; APARATOS.len()] {
    let mut r = [Regla::VACIA; APARATOS.len()];
    let mut i = 0;
    while i < APARATOS.len() {
        r[i] = Regla::pci(INTEL, APARATOS[i]);
        i += 1;
    }
    r
}

const ELEGIBLES: [Regla; APARATOS.len()] = reglas();

controlador::modulo! {
    nombre: "ctl-video-intel-gen4",
    familia: Video,
    reglas: &ELEGIBLES,
    firmware: &[],
    iniciar: controlador_video::iniciar,
}
