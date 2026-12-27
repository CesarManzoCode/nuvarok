//! Módulo de los Ethernet Intel de la serie 700: X710, XL710, XXV710 y X722.
//! El firmware del chip lleva el enlace, el conmutador y los filtros, y se le
//! pide por la cola de administración; las colas de tramas se programan en la
//! memoria que el chip toma prestada al equipo (HMC).

#![no_std]
#![no_main]

extern crate alloc;

mod admin;
mod chip;
mod hmc;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::red::{ControladorRed, Red};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Contexto, Fallo, Regla};
use intel_ethernet::{mac_al_azar, mac_texto, mac_valida, tarjeta};

use chip::Serie700;

controlador::modulo! {
    nombre: "ctl-red-i40e",
    familia: Red,
    reglas: &[
        Regla::pci(0x8086, 0x1572),
        Regla::pci(0x8086, 0x1580),
        Regla::pci(0x8086, 0x1581),
        Regla::pci(0x8086, 0x1583),
        Regla::pci(0x8086, 0x1584),
        Regla::pci(0x8086, 0x1585),
        Regla::pci(0x8086, 0x1586),
        Regla::pci(0x8086, 0x1587),
        Regla::pci(0x8086, 0x1588),
        Regla::pci(0x8086, 0x1589),
        Regla::pci(0x8086, 0x158a),
        Regla::pci(0x8086, 0x158b),
        Regla::pci(0x8086, 0x15ff),
        Regla::pci(0x8086, 0x104e),
        Regla::pci(0x8086, 0x104f),
        Regla::pci(0x8086, 0x101f),
        Regla::pci(0x8086, 0x0dd2),
        Regla::pci(0x8086, 0x0cf8),
        Regla::pci(0x8086, 0x0d58),
        Regla::pci(0x8086, 0x37ce),
        Regla::pci(0x8086, 0x37cf),
        Regla::pci(0x8086, 0x37d0),
        Regla::pci(0x8086, 0x37d1),
        Regla::pci(0x8086, 0x37d2),
        Regla::pci(0x8086, 0x37d3),
        Regla::pci(0x8086, 0x0dda),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let cap = Capacidades::de(&aparato);
    cap.despertar()?;
    let id = cap.leer16(2)?;
    // Los contadores de puerto llegan a 0x310000.
    let regs = Registros::bar(&aparato, 0, 0x40_0000).con("los registros del BAR 0")?;
    let dma = Dma::nuevo(&aparato, 64)?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro(true)", e))?;
    let mut chip = Serie700::nueva(regs, &dma, id)?;
    let mut mac = match chip.identificar(&mut diario) {
        Ok(mac) => mac,
        Err(f) => {
            chip.apagar_admin();
            let _ = aparato.bus_maestro(false);
            return Err(f.en(&format!("al identificar el chip {id:#06x}")));
        }
    };
    if !mac_valida(&mac) {
        mac = mac_al_azar();
        diario.anotar(format!("el firmware no dio una dirección válida: se usa {}", mac_texto(&mac)));
    }
    Ok(tarjeta::arrancar(chip, aparato, avisos, diario, &dma, mac)?)
}
