//! Módulo de los Adaptec SmartHBA y SmartRAID (series 1000, 2000 y 3000) y de
//! los HPE Smart Array Gen10 en adelante: la interfaz PQI de Microchip.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod registros;
mod topologia;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-smartpqi",
    familia: Almacenamiento,
    // Todos se presentan así; el subsistema solo dice la marca y el modelo.
    reglas: &[Regla::pci(0x9005, 0x028f)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let a = adaptador::Pqi::iniciar(aparato.pci()?, avisos, &mut diario)?;
    Ok(Box::new(hba::Controlador::nuevo(a, diario)?))
}
