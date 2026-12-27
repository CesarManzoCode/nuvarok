//! Los aparatos de sonido por USB (USB Audio 1.0, 2.0 y 3.0): altavoces,
//! audífonos, diademas, micrófonos, interfaces de audio y las cámaras con
//! micrófono. Los puertos MIDI que vengan en la misma función se manejan con la
//! biblioteca `usb-midi`.

#![no_std]
#![no_main]

extern crate alloc;

mod armado;
mod control;
mod flujo;
mod formato;
mod grafo;
mod mezclador;
mod modelo;
mod rarezas;
mod tarjeta;
mod v4;

use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-usb-audio",
    familia: Sonido,
    reglas: &[Regla::usb_subclase(0x01, 0x01)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    tarjeta::armar(aparato.usb()?, avisos, diario)
}
