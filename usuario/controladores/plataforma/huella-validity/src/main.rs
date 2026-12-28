//! Lectores de huella de Validity que dan la imagen: VFS101 (`v101.rs`),
//! VFS300 y 301 (`v301.rs`), VFS0050 (`v0050.rs`), VFS5011 y sus parientes
//! (`v5011.rs`) y VFS7552 (`v7552.rs`). Las secuencias fijas de cada uno están
//! en `datos/`, en el formato de `guion.rs`.

#![no_std]
#![no_main]

extern crate alloc;

mod guion;
mod v0050;
mod v101;
mod v301;
mod v5011;
mod v7552;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use lector_huella::{EnEquipo, iniciar as iniciar_lector};

const V101: u64 = 101;
const V301: u64 = 301;
const V0050: u64 = 50;
const V5011: u64 = 5011;
const V7552: u64 = 7552;

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    match contexto.dato {
        V101 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(v101::V101::default()))),
        V301 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(v301::V301))),
        V0050 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(v0050::V0050))),
        V5011 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(v5011::V5011))),
        V7552 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(v7552::V7552::default()))),
        d => Err(Fallo::protocolo(alloc::format!("lector Validity desconocido (dato {})", d))),
    }
}

const fn r(producto: u16, dato: u64) -> Regla {
    Regla::usb(0x138a, producto).dato(dato)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-validity",
    familia: Plataforma,
    reglas: &[
        r(0x0001, V101), r(0x0005, V301), r(0x0008, V301), r(0x0050, V0050),
        r(0x0010, V5011), r(0x0011, V5011), r(0x0015, V5011), r(0x0017, V5011), r(0x0018, V5011),
        r(0x0091, V7552),
    ],
    firmware: &[],
    iniciar: iniciar,
}
