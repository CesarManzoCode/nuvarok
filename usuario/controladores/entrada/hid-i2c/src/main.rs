//! HID sobre I²C (especificación de Microsoft, versión 1.0): los paneles y
//! pantallas táctiles, teclados y lápices de casi todos los portátiles. El
//! protocolo está en `transporte.rs`; qué es cada aparato lo dice su descriptor
//! de informes (biblioteca `hid`).

#![no_std]
#![no_main]

extern crate alloc;

mod transporte;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-entrada-hid-i2c",
    familia: Entrada,
    // El identificador de la especificación, el que usan algunos y el de los
    // que lo describen con propiedades.
    reglas: &[Regla::acpi("PNP0C50"), Regla::acpi("ACPI0C50"), Regla::acpi("hid-over-i2c")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, identidad, avisos, mut diario, .. } = contexto;
    // Declara el identificador de HID pero no lo habla.
    if identidad.textos.iter().any(|t| t.starts_with("CHPN0001")) {
        return Err(Fallo::no_soportado("el Chipone ICN8505 dice ser HID y no lo es"));
    }
    let (bus, descriptor, datos) = transporte::arrancar(aparato.i2c()?, avisos, &mut diario)?;
    hid::ControladorHid::arrancar(bus, &descriptor, datos, diario)
}
