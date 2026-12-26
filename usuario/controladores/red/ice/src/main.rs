//! Módulo de los Ethernet Intel de la serie 800: E810, E822, E823 y E830. El
//! chip no clasifica tramas hasta que se le carga el paquete DDP de Intel; el
//! firmware lleva el enlace, el conmutador y el planificador de envío, y todo
//! se le pide por la cola de administración.

#![no_std]
#![no_main]

extern crate alloc;

mod admin;
mod chip;
mod ddp;
mod reparto;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::red::{ControladorRed, Red};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Contexto, Fallo, Regla};
use intel_ethernet::{mac_al_azar, mac_texto, mac_valida, tarjeta};

use chip::Serie800;

/// El paquete que programa cómo el chip entiende las tramas.
const PAQUETE: &str = "intel/ice/ddp/ice.pkg";

controlador::modulo! {
    nombre: "ctl-red-ice",
    familia: Red,
    reglas: &[
        // E810.
        Regla::pci(0x8086, 0x1591),
        Regla::pci(0x8086, 0x1592),
        Regla::pci(0x8086, 0x1593),
        Regla::pci(0x8086, 0x1599),
        Regla::pci(0x8086, 0x159a),
        Regla::pci(0x8086, 0x159b),
        // E823.
        Regla::pci(0x8086, 0x124c),
        Regla::pci(0x8086, 0x124d),
        Regla::pci(0x8086, 0x124e),
        Regla::pci(0x8086, 0x124f),
        Regla::pci(0x8086, 0x151d),
        Regla::pci(0x8086, 0x188a),
        Regla::pci(0x8086, 0x188b),
        Regla::pci(0x8086, 0x188c),
        Regla::pci(0x8086, 0x188d),
        Regla::pci(0x8086, 0x188e),
        // E822.
        Regla::pci(0x8086, 0x1888),
        Regla::pci(0x8086, 0x1890),
        Regla::pci(0x8086, 0x1891),
        Regla::pci(0x8086, 0x1892),
        Regla::pci(0x8086, 0x1893),
        Regla::pci(0x8086, 0x1894),
        Regla::pci(0x8086, 0x1897),
        Regla::pci(0x8086, 0x1898),
        Regla::pci(0x8086, 0x1899),
        Regla::pci(0x8086, 0x189a),
        // E830.
        Regla::pci(0x8086, 0x12d1),
        Regla::pci(0x8086, 0x12d2),
        Regla::pci(0x8086, 0x12d3),
        Regla::pci(0x8086, 0x12d5),
        Regla::pci(0x8086, 0x12d8),
        Regla::pci(0x8086, 0x12da),
        Regla::pci(0x8086, 0x12dc),
        Regla::pci(0x8086, 0x12dd),
        Regla::pci(0x8086, 0x12de),
    ],
    firmware: &[PAQUETE],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let cap = Capacidades::de(&aparato);
    cap.despertar()?;
    let id = cap.leer16(2)?;
    let paquete = firmware.leer(PAQUETE).map_err(|f| f.en("sin el paquete DDP el chip no recibe (/usr/lib/firmware/intel/ice/ddp/ice.pkg)"))?;
    // Los contadores de puerto llegan a 0x380000 y pico.
    let regs = Registros::bar(&aparato, 0, 0x40_0000).con("los registros del BAR 0")?;
    let dma = Dma::nuevo(&aparato, 64)?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro(true)", e))?;
    let mut chip = Serie800::nueva(regs, &dma, id, paquete)?;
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
