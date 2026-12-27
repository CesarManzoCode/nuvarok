//! IPP sobre USB (interfaz 7/1/4): impresoras y multifunción modernas. Cada interfaz
//! es un canal HTTP aparte, para IPP (imprimir) y eSCL (escanear); el servicio junta
//! los canales del mismo aparato.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::impresion::{ControladorImpresion, Impresion};
use controlador::modulo::AparatoModulo;
use controlador::{Causa, Contexto, Fallo, Regla};
use impresion_usb::{CanalUsb, PROTOCOLO_HTTP};

controlador::modulo! {
    nombre: "ctl-impresion-ipp-usb",
    familia: Impresion,
    reglas: &[Regla::usb_interfaz(7, 1, PROTOCOLO_HTTP)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorImpresion>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Usb(usb) = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este módulo es para aparatos USB"));
    };
    Ok(Box::new(CanalUsb::abrir(usb, avisos, diario, &[PROTOCOLO_HTTP])?))
}
