//! Mandos de Nintendo: Switch Pro y Joy-Con (USB, soporte de carga y
//! Bluetooth), el adaptador de cuatro mandos de GameCube y el Wii Remote con
//! sus extensiones y el Wii U Pro (Bluetooth). Formatos en la hoja I-121.

#![no_std]
#![no_main]

extern crate alloc;

mod gamecube;
mod switch;
mod wii;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada, luz};
use controlador::{Contexto, Fallo, Regla};
use hid::Dispositivo;

const SWITCH: u64 = 1;
const GAMECUBE: u64 = 2;
const WII: u64 = 3;

const JUGADORES: [u32; 4] = [luz::JUGADOR_1, luz::JUGADOR_2, luz::JUGADOR_3, luz::JUGADOR_4];

controlador::modulo! {
    nombre: "ctl-entrada-nintendo",
    familia: Entrada,
    reglas: &[
        Regla::usb(0x057e, 0x2009).interfaz_usb(3, 0, 0).dato(SWITCH),
        Regla::usb(0x057e, 0x200e).interfaz_usb(3, 0, 0).dato(SWITCH),
        Regla::usb(0x057e, 0x0337).dato(GAMECUBE),
        Regla::otro("bluetooth", "hid:057e:2006").dato(SWITCH),
        Regla::otro("bluetooth", "hid:057e:2007").dato(SWITCH),
        Regla::otro("bluetooth", "hid:057e:2009").dato(SWITCH),
        Regla::otro("bluetooth", "hid:057e:0306").dato(WII),
        Regla::otro("bluetooth", "hid:057e:0330").dato(WII),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let (transporte, datos) = hid::abrir(aparato, avisos)?;
    match dato {
        GAMECUBE => Dispositivo::arrancar(transporte, gamecube::Adaptador::nuevo(datos), gamecube::MAYOR, diario),
        WII => Dispositivo::arrancar(transporte, wii::Wii::nuevo(datos), wii::MAYOR, diario),
        _ => Dispositivo::arrancar(transporte, switch::Switch::nuevo(datos), switch::MAYOR, diario),
    }
}
