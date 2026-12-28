//! Módulo de los controladores AHCI: SATA de cualquier fabricante que siga la
//! especificación AHCI, con las rarezas de los que se apartan de ella.
//!
//! - `ahci`: los registros, la memoria de DMA y los puertos.
//! - `rarezas`: qué controladores maneja y qué hacen mal ellos y sus discos.
//! - `paquetes`: las unidades ATAPI, cada una en su hilo.
//! - `unidades`: lo que ve el servicio `disco`.

#![no_std]
#![no_main]

extern crate alloc;

mod ahci;
mod paquetes;
mod rarezas;
mod unidades;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo};

controlador::modulo! {
    nombre: "ctl-almacenamiento-ahci",
    familia: Almacenamiento,
    reglas: rarezas::REGLAS,
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    Ok(Box::new(unidades::iniciar(contexto)?))
}
