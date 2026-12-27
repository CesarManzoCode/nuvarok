//! HID por el Surface Aggregator: el teclado y el panel táctil que el
//! controlador de plataforma de las Surface publica en el bus `sam-hid`. Aquí
//! solo se habla por su canal (`controlador::remoto::hid`); qué es cada aparato
//! lo dice su descriptor de informes (biblioteca `hid`).

#![no_std]
#![no_main]

extern crate alloc;

mod transporte;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-entrada-hid-sam",
    familia: Entrada,
    reglas: &[Regla::otro("sam-hid", "teclado"), Regla::otro("sam-hid", "panel")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let (bus, descriptor, datos) = transporte::arrancar(aparato, avisos)?;
    hid::ControladorHid::arrancar(bus, &descriptor, datos, diario)
}
