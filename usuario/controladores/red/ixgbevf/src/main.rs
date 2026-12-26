//! Módulo de las funciones virtuales de los Ethernet Intel de 10 Gbit/s
//! (82599, X540, X550, X552/X553). La función física reparte; a ella se le pide
//! todo lo que no sea de las colas propias, por el buzón (`buzon.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod buzon;
mod chip;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::red::{ControladorRed, Red};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Contexto, Fallo, Regla};
use intel_ethernet::{mac_al_azar, mac_texto, mac_valida, tarjeta};

use chip::Funcion;

controlador::modulo! {
    nombre: "ctl-red-ixgbevf",
    familia: Red,
    reglas: &[
        Regla::pci(0x8086, 0x10ed),
        Regla::pci(0x8086, 0x152e),
        Regla::pci(0x8086, 0x1515),
        Regla::pci(0x8086, 0x1530),
        Regla::pci(0x8086, 0x1565),
        Regla::pci(0x8086, 0x1564),
        Regla::pci(0x8086, 0x15a8),
        Regla::pci(0x8086, 0x15a9),
        Regla::pci(0x8086, 0x15c5),
        Regla::pci(0x8086, 0x15b4),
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
    let regs = Registros::bar(&aparato, 0, 0x4000).con("los registros del BAR 0")?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let mut chip = Funcion::nueva(regs, id);
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro(true)", e))?;
    let mut mac = chip.identificar(&mut diario).con(&format!("al identificar la función virtual {id:#06x}"))?;
    let asignada = mac_valida(&mac);
    if !asignada {
        mac = mac_al_azar();
        diario.anotar(format!("la función física no asignó dirección: se pide {}", mac_texto(&mac)));
    }
    Ok(tarjeta::arrancar(chip, aparato, avisos, diario, &dma, mac)?)
}
