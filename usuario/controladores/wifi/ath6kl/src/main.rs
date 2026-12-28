//! Módulo de los Wi-Fi Atheros AR6003 y AR6004 (firmware *FullMAC*), por USB y
//! SDIO. El firmware hace la asociación; el equipo, el saludo de claves.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod hw;
mod sdio;
mod usb;
mod wmi;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-wifi-ath6kl",
    familia: Wifi,
    reglas: &[
        Regla::usb(0x0cf3, 0x9374),
        Regla::usb(0x0cf3, 0x9375),
        Regla::usb(0x04da, 0x390d),
        Regla::sdio(0x0271, 0x0300),
        Regla::sdio(0x0271, 0x0301),
        Regla::sdio(0x0271, 0x0400),
        Regla::sdio(0x0271, 0x0401),
        Regla::sdio(0x0271, 0x0402),
        Regla::sdio(0x0271, 0x0418),
        Regla::sdio(0x0271, 0x0419),
    ],
    firmware: &["ath6k/AR6003/*/*", "ath6k/AR6004/*/*"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    Ok(Box::new(chip::Ath6kl::nuevo(contexto)?))
}
