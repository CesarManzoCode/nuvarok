//! El teclado y el puntero paravirtuales de Xen (vkbd): una página compartida
//! por la que el dorso manda sucesos. Los datos del protocolo, en I-084.
//! Declaración: `docs/declaraciones/ctl-entrada-xen-vkbd.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod vkbd;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-entrada-xen-vkbd",
    familia: Entrada,
    reglas: &[Regla::otro("xen", "vkbd")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::no_soportado("este controlador solo maneja el teclado de Xen"));
    };
    let canal = conexion
        .downcast::<biblioteca::Canal>()
        .map_err(|_| Fallo::protocolo("la conexión de Xen no es un canal"))?;
    let aparato = Box::new(controlador::remoto::xen::Cliente::nuevo(*canal)?);
    Ok(Box::new(vkbd::Vkbd::abrir(aparato, avisos, diario)?))
}
