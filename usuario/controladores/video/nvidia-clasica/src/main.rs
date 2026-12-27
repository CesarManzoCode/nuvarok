//! Módulo de las gráficas NVIDIA Kepler, Maxwell 1 y 2, Pascal y Volta.
//! Declaración: `docs/declaraciones/ctl-video-nvidia-clasica.md`.
//!
//! | Archivo | Qué es |
//! |---|---|
//! | `bios` | el VBIOS: tablas DCB, salidas, PLL y guiones |
//! | `chip`, `bus`, `mem` | familia, GPIO/I²C/AUX y VRAM |
//! | `canal`, `motor`, `modo`, `supervisor` | los canales EVO y NVDisplay |
//! | `sor`, `dp`, `conectores` | los codificadores, DisplayPort y los conectores |
//! | `copias` | el canal de PFIFO y el motor de copia |
//! | `motores` | el motor de gráficos: arranque seguro, contextos, 2D, dibujo y trabajos |
//! | `energia` | temperatura, ventilador, relojes y arranque de la placa |
//! | `vista` | lo que se ve: cambios de modo, puntero, color, sonido, brillo |
//! | `controlador_video` | lo que ve el servicio |

#![no_std]
#![no_main]
// Los bloques describen el hardware entero, no solo lo que hoy se llama.
#![allow(dead_code)]

extern crate alloc;

mod bios;
mod bus;
mod canal;
mod chip;
mod conectores;
mod controlador_video;
mod copias;
mod dp;
mod energia;
mod mem;
mod modo;
mod motor;
mod motores;
mod ramas;
mod relojes;
mod sor;
mod soporte;
mod supervisor;
mod vista;

use controlador::Regla;
use controlador::familias::video::Video;

/// Cada bloque de identificadores de 64 en el que hay chips de estas familias,
/// como controlador VGA o de cómputo 3D.
macro_rules! reglas {
    ($($bloque:literal),* $(,)?) => {
        &[$(
            Regla::pci_mascara(chip::NVIDIA, $bloque, 0xffc0).clase_pci(3, 0),
            Regla::pci_mascara(chip::NVIDIA, $bloque, 0xffc0).clase_pci(3, 2),
        )*]
    };
}

controlador::modulo! {
    nombre: "ctl-video-nvidia-clasica",
    familia: Video,
    reglas: reglas!(
        0x0f80, 0x0fc0, 0x1000, 0x1180, 0x11c0, 0x1280, 0x1300, 0x1340, 0x1380, 0x13c0, 0x1400, 0x15c0, 0x1600,
        0x1640, 0x1700, 0x1740, 0x1780, 0x17c0, 0x1b00, 0x1b40, 0x1b80, 0x1bc0, 0x1c00, 0x1c40, 0x1c80, 0x1cc0,
        0x1d00, 0x1d40, 0x1d80, 0x1dc0,
    ),
    // Solo desde Maxwell 2: los de antes usan el microcódigo que va en `motores`.
    firmware: &[
        "nvidia/gm200/acr/*.bin",
        "nvidia/gm200/gr/*.bin",
        "nvidia/gm204/acr/*.bin",
        "nvidia/gm204/gr/*.bin",
        "nvidia/gm206/acr/*.bin",
        "nvidia/gm206/gr/*.bin",
        "nvidia/gp100/acr/*.bin",
        "nvidia/gp100/gr/*.bin",
        "nvidia/gp102/acr/*.bin",
        "nvidia/gp102/gr/*.bin",
        "nvidia/gp102/nvdec/scrubber.bin",
        "nvidia/gp102/sec2/*.bin",
        "nvidia/gp104/acr/*.bin",
        "nvidia/gp104/gr/*.bin",
        "nvidia/gp104/nvdec/scrubber.bin",
        "nvidia/gp104/sec2/*.bin",
        "nvidia/gp106/acr/*.bin",
        "nvidia/gp106/gr/*.bin",
        "nvidia/gp106/nvdec/scrubber.bin",
        "nvidia/gp106/sec2/*.bin",
        "nvidia/gp107/acr/*.bin",
        "nvidia/gp107/gr/*.bin",
        "nvidia/gp107/nvdec/scrubber.bin",
        "nvidia/gp107/sec2/*.bin",
        "nvidia/gp108/acr/*.bin",
        "nvidia/gp108/gr/*.bin",
        "nvidia/gp108/nvdec/scrubber.bin",
        "nvidia/gp108/sec2/*.bin",
        "nvidia/gv100/acr/*.bin",
        "nvidia/gv100/gr/*.bin",
        "nvidia/gv100/nvdec/scrubber.bin",
        "nvidia/gv100/sec2/*.bin",
    ],
    iniciar: controlador_video::iniciar,
}
