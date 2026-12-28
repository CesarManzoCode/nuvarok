//! Módulo de las controladoras RAID MegaRAID de LSI/Broadcom: las MFI (SAS1078,
//! Gen2 SAS2108 y las «skinny» SAS2008) y las Fusion (SAS2208 a las Aero/Sea).
//!
//! - `chip`: registros, estado del firmware, reinicios y entrega de tramas.
//! - `ordenes`: tramas MFI: órdenes directas, volúmenes, discos y sucesos.
//! - `fusion`: el arranque, las colas y las peticiones de las Fusion.
//! - `mapa`: el mapa de RAID, con el que una orden va derecho al disco.
//! - `adaptador`: la memoria y lo que `lsi::Hba` pide de la controladora.
//!
//! Lo que el mapa no explica va por el firmware, que lo calcula él.

#![no_std]
#![no_main]

extern crate alloc;

mod adaptador;
mod chip;
mod fusion;
mod mapa;
mod ordenes;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::reglas::Regla;
use controlador::{Contexto, Fallo};

use chip::Modelo;

const fn regla(aparato: u16, modelo: Modelo) -> Regla {
    Regla::pci(lsi::FABRICANTE, aparato).dato(modelo as u64)
}

controlador::modulo! {
    nombre: "ctl-almacenamiento-megaraid",
    familia: Almacenamiento,
    reglas: &[
        regla(0x0060, Modelo::Sas1078), regla(0x007c, Modelo::Sas1078),
        regla(0x0078, Modelo::Gen2), regla(0x0079, Modelo::Gen2),
        regla(0x0071, Modelo::Skinny), regla(0x0073, Modelo::Skinny),
        regla(0x005b, Modelo::Thunderbolt),
        regla(0x005d, Modelo::Invader), regla(0x005f, Modelo::Invader), regla(0x00ce, Modelo::Invader),
        regla(0x00cf, Modelo::Invader), regla(0x0052, Modelo::Invader), regla(0x0053, Modelo::Invader),
        regla(0x0014, Modelo::Ventura), regla(0x0015, Modelo::Ventura), regla(0x0016, Modelo::Ventura),
        regla(0x0017, Modelo::Ventura), regla(0x001b, Modelo::Ventura), regla(0x001c, Modelo::Ventura),
        // Aero y Sea en modo seguro; las variantes sin él no se atienden.
        regla(0x10e1, Modelo::Ventura), regla(0x10e2, Modelo::Ventura),
        regla(0x10e5, Modelo::Ventura), regla(0x10e6, Modelo::Ventura),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    Ok(lsi::Hba::nuevo(adaptador::Mega::abrir(contexto)?)?)
}
