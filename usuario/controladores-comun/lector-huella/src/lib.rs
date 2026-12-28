//! Lo común de los lectores de huella, por USB o SPI: el enlace con el aparato, el
//! trait que implementa cada lector (`Sensor`) y el controlador de la familia
//! `plataforma` que lo envuelve (`Lector`).
//!
//! Cada operación de un lector es una función `async` que se escribe en orden,
//! paso por paso. Las que esperan el dedo (inscribir, identificar) avanzan solas
//! con los avisos del bus, sin detener al servicio, y se pueden cancelar; las
//! cortas (preparar, listar, borrar) se hacen enteras en el momento.

#![no_std]

extern crate alloc;

pub mod enlace;
pub mod imagenes;
pub mod lector;

pub use enlace::Enlace;
pub use imagenes::{EnEquipo, SensorImagen};
pub use lector::{Donde, Ficha, Guardada, Sensor, id_de, iniciar};
