//! Cualquier aparato HID por USB: teclados, ratones, paneles y pantallas
//! táctiles, lápices, mandos, volantes y teclas de multimedia. Lo que es cada
//! uno lo dice su descriptor de informes (biblioteca `hid`).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};
use hid::Validez;

controlador::modulo! {
    nombre: "ctl-entrada-hid-usb",
    familia: Entrada,
    reglas: &[Regla::usb_clase(hid::usb::CLASE)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    hid::usb::arrancar(aparato.usb()?, avisos, diario, Validez::Punta)
}
