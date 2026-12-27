//! Impresoras de la clase USB 7/1: unidireccionales, bidireccionales y, si la misma
//! interfaz trae una alternativa de IPP sobre USB, por HTTP (que da estado y
//! opciones completas). La que solo ofrece IEEE 1284.4 (protocolo 3) se maneja por
//! su canal de imprimir.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::impresion::{ControladorImpresion, Impresion};
use controlador::modulo::AparatoModulo;
use controlador::{Causa, Contexto, Fallo, Regla};
use impresion_usb::{CanalUsb, PROTOCOLO_1284_4, PROTOCOLO_BIDIRECCIONAL, PROTOCOLO_HTTP, PROTOCOLO_UNIDIRECCIONAL};

controlador::modulo! {
    nombre: "ctl-impresion-usb",
    familia: Impresion,
    reglas: &[
        Regla::usb_interfaz(7, 1, PROTOCOLO_UNIDIRECCIONAL),
        Regla::usb_interfaz(7, 1, PROTOCOLO_BIDIRECCIONAL),
        Regla::usb_interfaz(7, 1, PROTOCOLO_1284_4),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorImpresion>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Usb(usb) = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este módulo es para impresoras USB"));
    };
    let preferidos = [PROTOCOLO_HTTP, PROTOCOLO_BIDIRECCIONAL, PROTOCOLO_UNIDIRECCIONAL, PROTOCOLO_1284_4];
    Ok(Box::new(CanalUsb::abrir(usb, avisos, diario, &preferidos)?))
}
