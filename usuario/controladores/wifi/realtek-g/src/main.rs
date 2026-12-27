//! Módulo de los 802.11b/g de Realtek: 8180 y 8185 por PCI y CardBus, 8187 y
//! 8187B por USB. El 8187SE se toma solo para decir que no anda.

#![no_std]
#![no_main]

extern crate alloc;

mod bus;
mod control;
mod eeprom;
mod pci;
mod radio;
mod regs;
mod tablas;
mod usb;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};

const PCI: u64 = 0;
const USB: u64 = 1;
const USB_B: u64 = 2;

controlador::modulo! {
    nombre: "ctl-wifi-realtek-g",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x10ec, 0x8180).dato(PCI),
        Regla::pci(0x10ec, 0x8185).dato(PCI),
        Regla::pci(0x10ec, 0x8199).dato(PCI),
        Regla::pci(0x1799, 0x6001).dato(PCI),
        Regla::pci(0x1799, 0x6020).dato(PCI),
        Regla::pci(0x1186, 0x3300).dato(PCI),
        Regla::pci(0x1186, 0x3301).dato(PCI),
        Regla::pci(0x1432, 0x7106).dato(PCI),
        Regla::pci(0x1799, 0x700f).dato(PCI),
        Regla::pci(0x1799, 0x701f).dato(PCI),
        Regla::usb(0x0bda, 0x8187).dato(USB),
        Regla::usb(0x0b05, 0x171d).dato(USB),
        Regla::usb(0x0769, 0x11f2).dato(USB),
        Regla::usb(0x0789, 0x010c).dato(USB),
        Regla::usb(0x0846, 0x6100).dato(USB),
        Regla::usb(0x0846, 0x6a00).dato(USB),
        Regla::usb(0x03f0, 0xca02).dato(USB),
        Regla::usb(0x0df6, 0x000d).dato(USB),
        Regla::usb(0x114b, 0x0150).dato(USB),
        Regla::usb(0x1371, 0x9401).dato(USB),
        Regla::usb(0x13d1, 0xabe6).dato(USB),
        Regla::usb(0x18e8, 0x6232).dato(USB),
        Regla::usb(0x1b75, 0x8187).dato(USB),
        Regla::usb(0x050d, 0x705e).dato(USB_B),
        Regla::usb(0x0bda, 0x8189).dato(USB_B),
        Regla::usb(0x0bda, 0x8197).dato(USB_B),
        Regla::usb(0x0bda, 0x8198).dato(USB_B),
        Regla::usb(0x0846, 0x4260).dato(USB_B),
        Regla::usb(0x0df6, 0x0028).dato(USB_B),
        Regla::usb(0x0df6, 0x0029).dato(USB_B),
        Regla::usb(0x1737, 0x0073).dato(USB_B),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, diario, .. } = contexto;
    let chip = if dato == PCI {
        let pci = pci::Pci::nuevo(aparato.pci()?, avisos)?;
        control::Rtl818x::pci(Box::new(pci), diario)?
    } else {
        let usb = usb::Usb::nuevo(aparato.usb()?, avisos)?;
        control::Rtl818x::usb(Box::new(usb), dato == USB_B, diario)?
    };
    Ok(Box::new(chip))
}
