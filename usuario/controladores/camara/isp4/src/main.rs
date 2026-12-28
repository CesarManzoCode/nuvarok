//! La cámara de los equipos AMD con ISP4 (Strix y siguientes): el sensor va al
//! procesador de imagen que está dentro de la gráfica, y su firmware maneja el
//! sensor y el PHY. Este módulo le pide cuadros por anillos en memoria.
//!
//! Lo que es de la gráfica llega por `PuertaIsp`, que el servicio `video`
//! ofrece por un canal cuando su controlador la maneja.

#![no_std]
#![no_main]

extern crate alloc;

mod camara;
mod isp;

use alloc::boxed::Box;

use controlador::familias::camara::{Camara, ControladorCamara};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-camara-isp4",
    familia: Camara,
    // El sensor de la cámara integrada de estos equipos.
    reglas: &[Regla::acpi("OMNI5C10")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { diario, .. } = contexto;
    Ok(Box::new(camara::CamaraIsp::nueva(diario)))
}
