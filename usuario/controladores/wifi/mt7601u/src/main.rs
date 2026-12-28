//! Módulo del Wi-Fi USB MediaTek MT7601U (802.11n de 2,4 GHz, un flujo).
//! Estación y monitor; el MLME y las tasas son del servicio.

#![no_std]
#![no_main]

extern crate alloc;

mod bus;
mod chip;
mod control;
mod eeprom;
mod mac;
mod phy;
mod regs;
mod tablas;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};

use bus::Llave;
use chip::Chip;

controlador::modulo! {
    nombre: "ctl-wifi-mt7601u",
    familia: Wifi,
    reglas: &[
        Regla::usb(0x0b05, 0x17d3),
        Regla::usb(0x0e8d, 0x760a),
        Regla::usb(0x0e8d, 0x760b),
        Regla::usb(0x13d3, 0x3431),
        Regla::usb(0x13d3, 0x3434),
        Regla::usb(0x148f, 0x7601),
        Regla::usb(0x148f, 0x760a),
        Regla::usb(0x148f, 0x760b),
        Regla::usb(0x148f, 0x760c),
        Regla::usb(0x148f, 0x760d),
        Regla::usb(0x2001, 0x3d04),
        Regla::usb(0x2717, 0x4106),
        Regla::usb(0x2955, 0x0001),
        Regla::usb(0x2955, 0x1001),
        Regla::usb(0x2955, 0x1003),
        Regla::usb(0x2a5f, 0x1000),
        Regla::usb(0x7392, 0x7710),
    ],
    firmware: &["mediatek/mt7601u.bin"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, .. } = contexto;
    let m = Llave::abrir(aparato.usb()?, avisos.duplicar()?)?;
    let mut chip = Chip::nuevo(m, avisos, diario, firmware);
    if let Err(f) = chip.arrancar() {
        let donde = chip.m.resumen();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}
