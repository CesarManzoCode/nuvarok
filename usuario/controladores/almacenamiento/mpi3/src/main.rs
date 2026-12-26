//! Módulo de las controladoras SAS/SATA/NVMe de Broadcom con MPI 3.0: la serie
//! 9600 (SAS4116), SAS5116 y las 52xx.
//!
//! - `chip`: registros, reinicios, inicio, colas y órdenes.
//! - `firmware`: hechos del firmware, páginas de configuración, destinos,
//!   sucesos y tareas.
//!
//! Lo que se hace con los discos es de `lsi::Hba`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod firmware;

use alloc::boxed::Box;

use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::reglas::Regla;
use controlador::{Contexto, Fallo};

/// La SAS4116, cuya cola de respuestas tiene que ser más larga.
pub const SAS4116: u64 = 0x00a5;

const fn regla(aparato: u16) -> Regla {
    Regla::pci(lsi::FABRICANTE, aparato).dato(aparato as u64)
}

controlador::modulo! {
    nombre: "ctl-almacenamiento-mpi3",
    familia: Almacenamiento,
    reglas: &[
        // SAS4116.
        regla(0x00a5),
        // SAS5116.
        regla(0x00b3), regla(0x00b4), regla(0x00b5), regla(0x00b6), regla(0x00b8),
        // 5248 y 5204.
        regla(0x00f0), regla(0x00f1), regla(0x00f2), regla(0x00f4), regla(0x00f5),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    Ok(lsi::Hba::nuevo(chip::Mpi3::abrir(contexto)?)?)
}
