//! Los Bluetooth de MediaTek (7663, 7668, 7902, 7920, 7921, 7922 y 7925): se
//! les habla con las órdenes WMT, por donde se les sube el firmware. Por USB,
//! SDIO y UART.

#![no_std]
#![no_main]

extern crate alloc;

mod reglas;
mod sdio;
mod uart;
mod usb;
mod wmt;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::bluetooth::{Bluetooth, ControladorBluetooth};
use controlador::{AparatoModulo, Contexto, Fallo};

controlador::modulo! {
    nombre: "ctl-bluetooth-mediatek",
    familia: Bluetooth,
    reglas: crate::reglas::LISTA,
    firmware: &[
        "mediatek/BT_RAM_CODE_*",
        "mediatek/mt7925/*",
        "mediatek/mt7927/*",
        "mediatek/mt7663pr2h.bin",
        "mediatek/mt7668pr2h.bin",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, dato, .. } = contexto;
    match aparato {
        AparatoModulo::Usb(aparato) => usb::abrir(aparato, avisos, diario, firmware),
        AparatoModulo::Sdio(tarjeta) => {
            let chip = u32::try_from(dato).unwrap_or(0);
            sdio::abrir(tarjeta, avisos, diario, firmware, chip)
        }
        AparatoModulo::Serie(puerto) => uart::abrir(puerto, avisos, diario, firmware),
        otro => Err(Fallo::no_soportado(&format!("un MediaTek colgado de {}", otro.bus()))),
    }
}
