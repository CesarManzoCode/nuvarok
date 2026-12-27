//! Módulo de las Wi-Fi de Marvell (familia mwifiex): el MAC va en su firmware y
//! se le habla con órdenes por PCIe, USB o SDIO. Muy usadas en las Surface.

#![no_std]
#![no_main]

extern crate alloc;

mod control;
mod hc;
mod pcie;
mod reorden;
mod sdio;
mod transporte;
mod usb;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

use transporte::Transporte;

/// `dato` de cada regla: el chip.
const C8766: u64 = 8766;
const C8787: u64 = 8787;
const C8797: u64 = 8797;
const C8801: u64 = 8801;
const C8887: u64 = 8887;
const C8897: u64 = 8897;
const C8997: u64 = 8997;

controlador::modulo! {
    nombre: "ctl-wifi-marvell",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x11ab, 0x2b30).dato(C8766),
        Regla::pci(0x11ab, 0x2b38).dato(C8897),
        Regla::pci(0x11ab, 0x2b42).dato(C8997),
        Regla::pci(0x1b4b, 0x2b42).dato(C8997),
        // El primer identificador es antes de cargar el firmware.
        Regla::usb(0x1286, 0x2041).dato(C8766),
        Regla::usb(0x1286, 0x2042).dato(C8766),
        Regla::usb(0x1286, 0x2043).dato(C8797),
        Regla::usb(0x1286, 0x2044).dato(C8797),
        Regla::usb(0x1286, 0x2049).dato(C8801),
        Regla::usb(0x1286, 0x204a).dato(C8801),
        Regla::usb(0x1286, 0x2052).dato(C8997),
        Regla::usb(0x1286, 0x204e).dato(C8997),
        Regla::sdio(0x02df, 0x9119).dato(C8787),
        Regla::sdio(0x02df, 0x9129).dato(C8797),
        Regla::sdio(0x02df, 0x9139).dato(C8801),
        Regla::sdio(0x02df, 0x912d).dato(C8897),
        Regla::sdio(0x02df, 0x9135).dato(C8887),
        Regla::sdio(0x02df, 0x9141).dato(C8997),
    ],
    firmware: &[
        "mrvl/pcie8766_uapsta.bin",
        "mrvl/pcie8897_uapsta.bin",
        "mrvl/pcie8897_uapsta_a0.bin",
        "mrvl/pcieusb8997_combo_v4.bin",
        "mrvl/pcieuart8997_combo_v4.bin",
        "mrvl/usb8766_uapsta.bin",
        "mrvl/usb8797_uapsta.bin",
        "mrvl/usb8801_uapsta.bin",
        "mrvl/usbusb8997_combo_v4.bin",
        "mrvl/sd8787_uapsta.bin",
        "mrvl/sd8797_uapsta.bin",
        "mrvl/sd8801_uapsta.bin",
        "mrvl/sd8887_uapsta.bin",
        "mrvl/sd8897_uapsta.bin",
        "mrvl/sdsd8997_combo_v4.bin",
        "mrvl/sdiouart8997_combo_v4.bin",
    ],
    iniciar: iniciar,
}

fn nombre(chip: u64) -> &'static str {
    match chip {
        C8766 => "88W8766",
        C8787 => "88W8787",
        C8797 => "88W8797",
        C8801 => "88W8801",
        C8887 => "88W8887",
        C8897 => "88W8897",
        _ => "88W8997",
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, mut diario, .. } = contexto;
    let propios = avisos.duplicar()?;
    let transporte: Box<dyn Transporte> = match aparato {
        AparatoModulo::Pci(a) => Box::new(pcie::Pcie::nuevo(a, dato, propios, firmware, &mut diario)?),
        AparatoModulo::Usb(a) => Box::new(usb::Usb::nuevo(a, dato, propios, firmware, &mut diario)?),
        AparatoModulo::Sdio(a) => Box::new(sdio::Sdio::nuevo(a, dato, propios, firmware, &mut diario)?),
        otro => return Err(Fallo::no_soportado(&alloc::format!("Marvell Wi-Fi no va por {}", otro.bus()))),
    };
    let tarjeta = control::Mwifiex::nuevo(transporte, nombre(dato), avisos, diario)?;
    Ok(Box::new(tarjeta))
}
