//! Módulo de las gráficas NVIDIA Turing, Ampere, Ada y Blackwell. El manejo
//! del hardware lo hace el RM, el programa de NVIDIA que corre en el GSP de la
//! gráfica; este módulo lo arranca y le habla. Declaración:
//! `docs/declaraciones/ctl-video-nvidia-gsp.md`.
//!
//! | Archivo | Qué es |
//! |---|---|
//! | `chip`, `base` | qué chip es; sus registros y su memoria DMA |
//! | `fw`, `vbios` | los archivos de firmware y el BIOS de video |
//! | `falcon`, `fsp`, `arranque` | cómo arranca y se descarga el GSP |
//! | `rpc`, `rm`, `datos` | los mensajes y los objetos del RM |
//! | `interrupciones` | el árbol de interrupciones |
//! | `memoria`, `mmu` | la memoria de video y las tablas de páginas |
//! | `imagen` | la pantalla: canales, modos, enlaces, planos y puntero |
//! | `cola`, `graficos` | los canales de los motores y el estado de gráficos |
//! | `dibujo` | los cuadros: sombreadores, texturas y profundidad |
//! | `codec` | el video comprimido: la lectura del flujo y el decodificador |
//! | `copia` | las operaciones 2D del servicio |
//! | `clientes` | los espacios y los trabajos de los programas |
//! | `energia` | lo que se mide y se elige del consumo |
//! | `controlador_video` | lo que ve el servicio `video` |

#![no_std]
#![no_main]
// Las piezas describen el hardware entero, no solo lo que hoy se llama.
#![allow(dead_code)]

extern crate alloc;

mod arranque;
mod base;
mod chip;
mod clientes;
mod codec;
mod cola;
mod controlador_video;
mod copia;
mod datos;
mod dibujo;
mod energia;
mod falcon;
mod fsp;
mod fw;
mod graficos;
mod imagen;
mod interrupciones;
mod memoria;
mod mmu;
mod rm;
mod rpc;
mod vbios;

use controlador::familias::video::Video;

controlador::modulo! {
    nombre: "ctl-video-nvidia-gsp",
    familia: Video,
    reglas: chip::IDENTIFICADORES,
    firmware: &["nvidia/*/gsp/*-570.144.bin"],
    iniciar: controlador_video::iniciar,
}
