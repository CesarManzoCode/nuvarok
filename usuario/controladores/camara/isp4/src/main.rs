//! La cámara de los equipos AMD con ISP4 (Strix y siguientes): el sensor va al
//! procesador de imagen que está dentro de la gráfica, y su firmware maneja el
//! sensor y el PHY. Este módulo le pide cuadros por anillos en memoria.
//!
//! Lo que es de la gráfica llega por `PuertaIsp`, que el controlador de video
//! todavía no ofrece.

#![no_std]
#![no_main]

extern crate alloc;

mod camara;
mod isp;

use alloc::boxed::Box;

use controlador::familias::camara::{Camara, ControladorCamara, PuertaIsp};
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-camara-isp4",
    familia: Camara,
    // El sensor de la cámara integrada de estos equipos.
    reglas: &[Regla::acpi("OMNI5C10")],
    firmware: &[],
    iniciar: iniciar,
}

fn puerta() -> Result<Box<dyn PuertaIsp>, Fallo> {
    Err(Fallo::nuevo(
        Causa::NoSoportado,
        "la cámara de este equipo pasa por el procesador de imagen de la gráfica AMD (ISP4), \
         y el controlador de video todavía no lo ofrece",
    ))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { diario, .. } = contexto;
    Ok(Box::new(camara::CamaraIsp::nueva(puerta()?, diario)))
}
