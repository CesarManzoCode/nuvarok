//! HID sobre SPI, versión 3 del protocolo (`PNP0C51`): las direcciones y los
//! códigos de lectura y escritura los da el `_DSM` del ACPI; los informes llegan
//! con una cabecera de sincronía y lo demás lo pone la biblioteca HID.

#![no_std]
#![no_main]

extern crate alloc;

mod transporte;

use alloc::boxed::Box;

use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};
use hid::{ControladorHid, Datos};

controlador::modulo! {
    nombre: "ctl-entrada-hid-spi",
    familia: Entrada,
    reglas: &[Regla::acpi("PNP0C51")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, mut diario, nombre, .. } = contexto;
    let aparato = match aparato {
        AparatoModulo::Spi(a) => a,
        otro => otro.spi()?,
    };
    let ruta = aparato.acpi().map_or(nombre, |a| a.ruta());
    let (spi, descriptor, d) = transporte::Spi::abrir(aparato, avisos, ruta.clone(), &mut diario)?;
    let datos = Datos {
        nombre: alloc::format!("aparato HID {:04x}:{:04x} por SPI", d.fabricante, d.producto),
        fabricante: d.fabricante,
        producto: d.producto,
        version: d.version,
        conexion: Conexion::Spi,
        ruta,
        validez: hid::rarezas::validez(d.fabricante, d.producto),
    };
    ControladorHid::arrancar(spi, &descriptor, datos, diario)
}
