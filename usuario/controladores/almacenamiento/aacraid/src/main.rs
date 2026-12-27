//! Módulo de los Adaptec (luego PMC y Microchip) series 2 a 8, y de los Dell
//! PERC y otros que comparten su firmware.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod chip;
mod fib;
mod topologia;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::reglas::campo::pci as campo;
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-aacraid",
    familia: Almacenamiento,
    reglas: &[
        // Dell PERC 2 y 3.
        Regla::pci(0x1028, 0x0001).subsistema(0x1028, 0x0001),
        Regla::pci(0x1028, 0x0002).subsistema(0x1028, 0x0002),
        Regla::pci(0x1028, 0x0003).subsistema(0x1028, 0x0003),
        Regla::pci(0x1028, 0x0004).subsistema(0x1028, 0x00d0),
        Regla::pci(0x1028, 0x0002).subsistema(0x1028, 0x00d1),
        Regla::pci(0x1028, 0x0002).subsistema(0x1028, 0x00d9),
        Regla::pci(0x1028, 0x000a).subsistema(0x1028, 0x0106),
        Regla::pci(0x1028, 0x000a).subsistema(0x1028, 0x011b),
        Regla::pci(0x1028, 0x000a).subsistema(0x1028, 0x0121),
        // Series 2 a 5.
        Regla::pci(0x9005, 0x0283),
        Regla::pci(0x9005, 0x0284),
        Regla::pci(0x9005, 0x0285),
        Regla::pci(0x9005, 0x0286),
        // Series 6, 7 y 8.
        Regla::pci(0x9005, 0x028b),
        Regla::pci(0x9005, 0x028c),
        Regla::pci(0x9005, 0x028d),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, identidad, avisos, mut diario, .. } = contexto;
    let v = &identidad.valores;
    let tarjeta = adaptador::Tarjeta::de(
        v[campo::FABRICANTE] as u16,
        v[campo::APARATO] as u16,
        v[campo::SUBSISTEMA_FABRICANTE] as u16,
        v[campo::SUBSISTEMA] as u16,
    );
    let a = adaptador::Aacraid::iniciar(aparato.pci()?, avisos, tarjeta, &mut diario)?;
    Ok(Box::new(hba::Controlador::nuevo(a, diario)?))
}
