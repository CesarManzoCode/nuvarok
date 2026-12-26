//! Los Bluetooth de Qualcomm y Atheros: AR3011 y AR3012, ROME, WCN685x y
//! WCN785x por USB; QCA2066 y QCA6390 por UART.

#![no_std]
#![no_main]

extern crate alloc;

mod reglas;
mod serie;
mod usb;
mod volcado;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::bluetooth::{Bluetooth, ControladorBluetooth};
use controlador::{AparatoModulo, Contexto, Fallo};

controlador::modulo! {
    nombre: "ctl-bluetooth-qualcomm",
    familia: Bluetooth,
    reglas: crate::reglas::LISTA,
    firmware: &["qca/*", "ar3k/*", "ath3k-1.fw"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, dato, .. } = contexto;
    match aparato {
        AparatoModulo::Usb(aparato) => match dato {
            reglas::AR3011 => usb::ar3011(aparato, firmware),
            reglas::AR3012 => usb::ar3012(aparato, avisos, diario, firmware),
            _ => usb::rome(aparato, avisos, diario, firmware),
        },
        AparatoModulo::Serie(puerto) => {
            let chip = if dato == reglas::QCA2066 { serie::Chip::Qca2066 } else { serie::Chip::Qca6390 };
            serie::abrir(puerto, avisos, diario, firmware, chip)
        }
        otro => Err(Fallo::no_soportado(&format!("un Qualcomm colgado de {}", otro.bus()))),
    }
}
