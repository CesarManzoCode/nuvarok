//! Módulo de las controladoras SAS de LSI/Broadcom con MPI 2.0 (SAS2004 a
//! SAS2308), MPI 2.5 (SAS3004, 3008 y 3108) y MPI 2.6 (SAS3.5 de tres modos:
//! SAS34xx a SAS39xx), en modo de adaptador (IT) o de RAID integrado (IR).
//!
//! - `chip`: registros, reinicios, inicio, colas y órdenes.
//! - `firmware`: páginas de configuración, destinos, sucesos y tareas.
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

/// Generaciones, en el dato de cada regla.
pub const SAS2: u64 = 20;
pub const SAS3: u64 = 25;
pub const SAS35: u64 = 26;

const fn regla(aparato: u16, generacion: u64) -> Regla {
    Regla::pci(lsi::FABRICANTE, aparato).dato(generacion)
}

controlador::modulo! {
    nombre: "ctl-almacenamiento-mpt-sas",
    familia: Almacenamiento,
    reglas: &[
        regla(0x0064, SAS2), regla(0x0065, SAS2), regla(0x006e, SAS2), regla(0x0070, SAS2),
        regla(0x0072, SAS2), regla(0x0074, SAS2), regla(0x0076, SAS2), regla(0x0077, SAS2),
        regla(0x007e, SAS2), regla(0x0080, SAS2), regla(0x0081, SAS2), regla(0x0082, SAS2),
        regla(0x0083, SAS2), regla(0x0084, SAS2), regla(0x0085, SAS2), regla(0x0086, SAS2),
        regla(0x0087, SAS2),
        regla(0x0090, SAS3), regla(0x0091, SAS3), regla(0x0094, SAS3), regla(0x0095, SAS3),
        regla(0x0096, SAS3), regla(0x0097, SAS3),
        regla(0x00aa, SAS35), regla(0x00ab, SAS35), regla(0x00ac, SAS35), regla(0x00ad, SAS35),
        regla(0x00ae, SAS35), regla(0x00af, SAS35), regla(0x00c0, SAS35), regla(0x00c1, SAS35),
        regla(0x00c2, SAS35), regla(0x00c3, SAS35), regla(0x00c4, SAS35), regla(0x00c5, SAS35),
        regla(0x00c6, SAS35), regla(0x00c7, SAS35), regla(0x00c8, SAS35), regla(0x00c9, SAS35),
        regla(0x00d0, SAS35), regla(0x00d1, SAS35), regla(0x00d2, SAS35),
        // 3816 y 3916, incluidas las variantes que el firmware marca como
        // alteradas o sin seguridad.
        regla(0x00e0, SAS35), regla(0x00e1, SAS35), regla(0x00e2, SAS35), regla(0x00e3, SAS35),
        regla(0x00e4, SAS35), regla(0x00e5, SAS35), regla(0x00e6, SAS35), regla(0x00e7, SAS35),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    Ok(lsi::Hba::nuevo(chip::Sas::abrir(contexto)?)?)
}
