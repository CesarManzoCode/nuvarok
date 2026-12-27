//! Lectores de huella de AuthenTec, que dan la imagen: AES1610 (`a1610.rs`),
//! AES1660 y AES2660 (`x660.rs`), AES2501 (`a2501.rs`), AES2550 y 2810
//! (`a2550.rs`), AES3500 y AES4000 (`a3k.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod a1610;
mod a2501;
mod a2550;
mod a3k;
mod comun;
mod tablas;
mod x660;

use alloc::boxed::Box;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use lector_huella::{EnEquipo, iniciar as iniciar_lector};

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    match contexto.dato {
        1610 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(a1610::A1610::default()))),
        1660 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(x660::X660::nuevo(&x660::AES1660)))),
        2660 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(x660::X660::nuevo(&x660::AES2660)))),
        2501 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(a2501::A2501::default()))),
        2550 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(a2550::A2550))),
        3500 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(a3k::A3k::nuevo(&a3k::AES3500)))),
        4000 => iniciar_lector(contexto, |_, _| Ok(EnEquipo(a3k::A3k::nuevo(&a3k::AES4000)))),
        d => Err(Fallo::protocolo(alloc::format!("lector AuthenTec desconocido (dato {})", d))),
    }
}

const fn r(producto: u16, dato: u64) -> Regla {
    Regla::usb(0x08ff, producto).dato(dato)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-authentec",
    familia: Plataforma,
    reglas: &[
        r(0x1600, 1610), r(0x1660, 1660), r(0x1680, 1660), r(0x1681, 1660), r(0x1682, 1660), r(0x1683, 1660),
        r(0x1684, 1660), r(0x1685, 1660), r(0x1686, 1660), r(0x1687, 1660), r(0x1688, 1660), r(0x1689, 1660),
        r(0x168a, 1660), r(0x168b, 1660), r(0x168c, 1660), r(0x168d, 1660), r(0x168e, 1660), r(0x168f, 1660),
        r(0x2500, 2501), r(0x2580, 2501), r(0x2550, 2550), r(0x2810, 2550),
        r(0x2660, 2660), r(0x2680, 2660), r(0x2681, 2660), r(0x2682, 2660), r(0x2683, 2660), r(0x2684, 2660),
        r(0x2685, 2660), r(0x2686, 2660), r(0x2687, 2660), r(0x2688, 2660), r(0x2689, 2660), r(0x268a, 2660),
        r(0x268b, 2660), r(0x268c, 2660), r(0x268d, 2660), r(0x268e, 2660), r(0x268f, 2660), r(0x2691, 2660),
        r(0x5501, 4000), r(0x5731, 3500),
    ],
    firmware: &[],
    iniciar: iniciar,
}
