//! Módulo de los discos NVMe por PCIe. Todo lo hace la biblioteca `nvme`; aquí
//! está qué aparatos toma.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};
use nvme::rarezas::APPLE;
use nvme::{EnlacePci, Nvme, Rarezas};

controlador::modulo! {
    nombre: "ctl-almacenamiento-nvme",
    familia: Almacenamiento,
    reglas: &[
        // Cualquiera que siga la norma.
        Regla::pci_clase(0x01, 0x08, 0x02),
        // Los de Apple dicen ser de otra clase.
        Regla::pci(APPLE, 0x2001),
        Regla::pci(APPLE, 0x2003),
        Regla::pci(APPLE, 0x2005),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, identidad, avisos, diario, .. } = contexto;
    // Fabricante y aparato: los dos primeros valores de una identidad PCI.
    let rarezas = Rarezas::de(identidad.valores[0] as u16, identidad.valores[1] as u16);
    let enlace = EnlacePci::nuevo(aparato.pci()?, avisos)?;
    Ok(Box::new(Nvme::abrir(Box::new(enlace), rarezas, diario)?))
}
