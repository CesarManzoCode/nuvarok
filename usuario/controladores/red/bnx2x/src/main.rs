//! Broadcom NetXtreme II de 10 Gbit (BCM57710 a 57840): reconoce el chip, lee
//! lo que el firmware de gestión sabe del puerto y lo dice entero. Todavía no
//! mueve tramas (ver su declaración).

#![no_std]
#![no_main]

extern crate alloc;

// Las primeras capas del controlador; parte de ellas aún no tiene quien la use.
#[allow(dead_code)]
mod chip;
mod hsi;
#[allow(dead_code)]
mod microcodigo;
mod regs;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::red::{ControladorRed, Red};
use controlador::pci::{Dma, Registros};
use controlador::{Contexto, Fallo, Regla};

use crate::chip::Chip;

const fn r(d: u16) -> Regla {
    Regla::pci(0x14e4, d)
}

controlador::modulo! {
    nombre: "ctl-red-bnx2x",
    familia: Red,
    reglas: &[
        r(0x164e), r(0x164f), r(0x1650), r(0x1662), r(0x1663), r(0x166f), r(0x168a), r(0x168d), r(0x168e), r(0x16a1),
        r(0x16a2), r(0x16a4), r(0x16a5), r(0x16a9), r(0x16ad), r(0x16ae), r(0x16af),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let aparato = contexto.aparato.pci()?;
    let id = aparato.config_leer(2, 2).map_err(|e| Fallo::sistema("leer el identificador", e))? as u16;
    if matches!(id, 0x166f | 0x16a9 | 0x16ad | 0x16af) {
        return Err(Fallo::no_soportado(&format!("la función virtual Broadcom {:#06x}", id)));
    }
    let registros = Registros::bar(&aparato, 0, 0x45_0004)?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let chip = Chip::identificar(aparato, registros, &dma)?;
    let p = chip.leer_puerto();
    Err(Fallo::no_soportado(&format!(
        "mover tramas con el {}: MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}, firmware de gestión {:#x}, carriles {:#010x}, \
         PHY externo {:#010x}, velocidades {:#010x}, enlace {:#010x}, rasgos {:#010x}",
        chip.descripcion(),
        p.mac[0],
        p.mac[1],
        p.mac[2],
        p.mac[3],
        p.mac[4],
        p.mac[5],
        p.version_arranque,
        p.carriles,
        p.phy_externo,
        p.capacidades,
        p.enlace,
        p.rasgos
    )))
}
