//! Módulo de la clase de video USB (UVC 1.0 a 1.5): cámaras web, capturadoras
//! y cámaras infrarrojas y de profundidad que hablan la clase.

#![no_std]
#![no_main]

extern crate alloc;

mod camara;
mod controles;
mod descriptores;
mod flujo;
mod rarezas;

use alloc::boxed::Box;

use controlador::familias::camara::{Camara, ControladorCamara};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-camara-uvc",
    familia: Camara,
    reglas: &[
        // La interfaz de control de video, con protocolo 0 (UVC 1.0, 1.1) o 1 (1.5).
        Regla::usb_subclase(0x0e, 0x01),
        // Las que hablan la clase diciéndose de fabricante.
        Regla::usb(0x046d, 0x08c1).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x046d, 0x08c2).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x046d, 0x08c3).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x046d, 0x08c5).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x046d, 0x08c6).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x046d, 0x08c7).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x1871, 0x0516).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x199e, 0x8102).interfaz_usb(0xff, 0x01, 0x00),
        Regla::usb(0x2833, 0x0211).interfaz_usb(0xff, 0x01, 0x00),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(camara::Uvc::abrir(aparato.usb()?, avisos, diario)?))
}
