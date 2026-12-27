//! El controlador táctil de Intel (THC) de las generaciones 11 a 13: un aparato
//! PCI que habla por SPI con el digitalizador (Surface y otros portátiles) y
//! entrega informes HID por DMA. Los paneles de mapa de calor los procesa la
//! biblioteca HID.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod transporte;

use alloc::boxed::Box;

use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};
use hid::{ControladorHid, Datos};

const fn thc(aparato: u16) -> Regla {
    Regla::pci(0x8086, aparato)
}

controlador::modulo! {
    nombre: "ctl-entrada-ithc",
    familia: Entrada,
    reglas: &[
        // Lakefield, Tiger Lake, Alder Lake y Raptor Lake, los dos puertos.
        thc(0x98d0), thc(0x98d1), thc(0xa0d0), thc(0xa0d1), thc(0x43d0), thc(0x43d1), thc(0x7ad8), thc(0x7ad9),
        thc(0x51d0), thc(0x51d1), thc(0x54d0), thc(0x54d1), thc(0x7a58), thc(0x7a59),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, identidad, avisos, mut diario, nombre, .. } = contexto;
    let alder = matches!(identidad.valores[1], 0x7ad8 | 0x7ad9 | 0x51d0 | 0x51d1 | 0x54d0 | 0x54d1);
    let (cable, descriptor) = transporte::Thc::abrir(aparato.pci()?, avisos, alder, nombre.clone(), &mut diario)?;
    let (fabricante, producto, version) = cable.identidad();
    let datos = Datos {
        nombre: alloc::format!("digitalizador {:04x}:{:04x} del controlador táctil de Intel", fabricante, producto),
        fabricante,
        producto,
        version,
        conexion: Conexion::Spi,
        ruta: nombre,
        validez: hid::rarezas::validez(fabricante, producto),
    };
    ControladorHid::arrancar(cable, &descriptor, datos, diario)
}
