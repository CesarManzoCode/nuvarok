//! Discos virtio (`virtio-blk`, virtio 1.3 sección 5.2), por PCI o por memoria:
//! una cola de pedidos, cada uno con su cabecera, sus datos y su byte de estado.
//! Los datos, en I-084. Declaración: `docs/declaraciones/ctl-almacenamiento-virtio-blk.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod disco;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-virtio-blk",
    familia: Almacenamiento,
    reglas: &[Regla::virtio(2)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    Ok(Box::new(disco::Disco::abrir(aparato.virtio()?, avisos, diario)?))
}
