//! Módulo de las funciones virtuales de los Ethernet Intel de 10 a 100 Gbit/s
//! de las series 700 y 800 (la «función virtual adaptativa»). La función física
//! reparte; a ella se le pide por mensajes todo lo que no sea mover tramas.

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

use chip::Virtual;

controlador::modulo! {
    nombre: "ctl-red-iavf",
    familia: Red,
    reglas: &[
        Regla::pci(0x8086, 0x154c),
        Regla::pci(0x8086, 0x1571),
        Regla::pci(0x8086, 0x1889),
        Regla::pci(0x8086, 0x37cd),
        Regla::pci(0x8086, 0x374d),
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
    let regs = Registros::bar(&aparato, 0, 0x1_0000).con("los registros del BAR 0")?;
    let dma = Dma::nuevo(&aparato, 64)?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro(true)", e))?;
    let mut chip = Virtual::nueva(regs, &dma, id)?;
    let mut mac = match chip.identificar(&mut diario) {
        Ok(mac) => mac,
        Err(f) => {
            chip.apagar_buzon();
            let _ = aparato.bus_maestro(false);
            return Err(f.en(&format!("al identificar la función virtual {id:#06x}")));
        }
    };
    if !mac_valida(&mac) {
        mac = mac_al_azar();
        diario.anotar(format!("la función física no asignó dirección: se pide {}", mac_texto(&mac)));
    }
    Ok(tarjeta::arrancar(chip, aparato, avisos, diario, &dma, mac)?)
}
