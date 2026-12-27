//! Los Bluetooth de Broadcom (del BCM20702 al BCM4378): arrancan con la ROM y
//! reciben un parche `.hcd`, que es una lista de órdenes HCI. Por USB y por
//! UART H4.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod reglas;

use alloc::boxed::Box;
use alloc::format;

use bluetooth_transporte::Adaptador;
use bluetooth_transporte::energia::linea;
use bluetooth_transporte::h4::H4;
use bluetooth_transporte::usb::Usb;
use controlador::buses::acpi::Valor;
use controlador::familias::bluetooth::{Bluetooth, ControladorBluetooth};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Contexto, Fallo};

controlador::modulo! {
    nombre: "ctl-bluetooth-broadcom",
    familia: Bluetooth,
    reglas: crate::reglas::LISTA,
    firmware: &["brcm/*.hcd"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, dato, .. } = contexto;
    match aparato {
        AparatoModulo::Usb(aparato) => {
            let apple = dato == reglas::APPLE;
            let adaptador = Adaptador::nuevo(
                Usb::abrir(aparato, avisos)?,
                diario,
                Box::new(move |e: &mut Usb, d: &mut Diario| {
                    // Los de Apple llevan su firmware puesto.
                    if apple { chip::sin_parche(e, d) } else { chip::usb(e, d, &firmware) }
                }),
            )?;
            Ok(Box::new(adaptador))
        }
        AparatoModulo::Serie(puerto) => {
            let despertar = linea(puerto.as_ref(), 0);
            let encender = linea(puerto.as_ref(), 1);
            // La dirección que el equipo guarda para el chip, si la dice.
            let direccion = puerto.acpi().and_then(|a| match a.propiedad("local-bd-address") {
                Ok(Some(Valor::Bytes(b))) => <[u8; 6]>::try_from(b.as_slice()).ok().filter(|d| *d != [0; 6]),
                _ => None,
            });
            let adaptador = Adaptador::nuevo(
                H4::abrir(puerto, avisos, chip::LENTA)?,
                diario,
                Box::new(move |e: &mut H4, d: &mut Diario| {
                    if let (Some(despertar), Some(encender)) = (&despertar, &encender) {
                        chip::reencender(despertar.as_ref(), encender.as_ref())?;
                    }
                    chip::serie(e, d, &firmware, direccion)
                }),
            )?;
            Ok(Box::new(adaptador))
        }
        otro => Err(Fallo::no_soportado(&format!("un Broadcom colgado de {}", otro.bus()))),
    }
}
