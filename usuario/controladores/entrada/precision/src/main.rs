//! Las pantallas táctiles por USB que no marcan sus contactos como manda la
//! especificación (`hid::rarezas`): se les hace caso al bit que de verdad usan.
//!
//! Los paneles de precisión de Windows y las pantallas y lápices que sí la
//! cumplen no necesitan este módulo: los llevan `hid-usb` y `hid-i2c` con la
//! misma biblioteca.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};
use hid::rarezas::{TABLA, validez};

/// Una regla por aparato de la tabla: más precisas que la de `hid-usb`.
const POR_APARATO: [Regla; TABLA.len()] = {
    let mut reglas = [Regla::VACIA; TABLA.len()];
    let mut i = 0;
    while i < TABLA.len() {
        reglas[i] = Regla::usb(TABLA[i].fabricante, TABLA[i].producto);
        i += 1;
    }
    reglas
};

controlador::modulo! {
    nombre: "ctl-entrada-precision",
    familia: Entrada,
    reglas: &POR_APARATO,
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.usb()?;
    let cual = validez(aparato.fabricante(), aparato.producto());
    hid::usb::arrancar(aparato, avisos, diario, cual)
}
