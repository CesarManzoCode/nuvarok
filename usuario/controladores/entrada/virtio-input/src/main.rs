//! virtio-input (virtio 1.3, 5.8): teclados, ratones, tabletas, pantallas táctiles
//! y mandos que el anfitrión entrega como sucesos de evdev. Los datos, en I-084.
//! Declaración: `docs/declaraciones/ctl-entrada-virtio-input.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aparato;
mod codigos;
mod traductor;

use alloc::boxed::Box;

use controlador::familias::entrada::{ControladorEntrada, Entrada};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-entrada-virtio-input",
    familia: Entrada,
    reglas: &[Regla::virtio(18)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(aparato::Entradas::abrir(aparato.virtio()?, avisos, diario)?))
}
