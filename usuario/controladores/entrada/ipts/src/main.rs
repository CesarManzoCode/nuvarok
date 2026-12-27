//! La pantalla táctil por el motor de gestión de Intel (IPTS), de las
//! generaciones 6 a 11 (Surface y otros portátiles): el digitalizador cuelga
//! del motor, que lo sirve por una función HECI propia y entrega los datos en
//! memoria. Sale como HID y los mapas de calor los procesa la biblioteca.

#![no_std]
#![no_main]

extern crate alloc;

mod mei;
mod sensor;
mod transporte;

use alloc::boxed::Box;

use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};
use hid::{ControladorHid, Datos};

/// Las funciones HECI dedicadas al táctil («iTouch»).
const fn itouch(aparato: u16) -> Regla {
    Regla::pci(0x8086, aparato)
}

controlador::modulo! {
    nombre: "ctl-entrada-ipts",
    familia: Entrada,
    reglas: &[
        itouch(0x9d3e), itouch(0xa2be), itouch(0x9de4), itouch(0xa364), itouch(0x02e4), itouch(0x06e4), itouch(0x34e4),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, mut diario, nombre, .. } = contexto;
    let cable = transporte::Ipts::abrir(aparato.pci()?, avisos, nombre.clone(), &mut diario)?;
    let descriptor = cable.descriptor()?;
    let (fabricante, producto) = cable.identidad();
    let datos = Datos {
        nombre: alloc::format!("pantalla táctil IPTS {:04x}:{:04x}", fabricante, producto),
        fabricante,
        producto,
        version: 0x100,
        conexion: Conexion::Spi,
        ruta: nombre,
        validez: hid::rarezas::validez(fabricante, producto),
    };
    ControladorHid::arrancar(cable, &descriptor, datos, diario)
}
