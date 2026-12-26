//! Módulo del Ethernet Intel de 10 Gbit/s: 82598, 82599 (X520), X540, X550 y
//! los integrados en Xeon D (X552/X553). El chip está en `chip.rs`; el enlace,
//! los módulos SFP+ y el PHY, en `enlace.rs`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod enlace;
mod flujo;
mod x550;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::red::{ControladorRed, Red};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Contexto, Fallo, Regla};
use intel_ethernet::{mac_al_azar, mac_texto, mac_valida, tarjeta};

use chip::{Generacion, Ixgbe};

const fn r(id: u16, g: Generacion) -> Regla {
    Regla::pci(0x8086, id).dato(g as u64)
}

use Generacion::{E82598, E82599, X540, X550, X550emA, X550emX};

const REGLAS_IXGBE: &[Regla] = &[
    r(0x10b6, E82598),
    r(0x1508, E82598),
    r(0x10c6, E82598),
    r(0x10c7, E82598),
    r(0x10c8, E82598),
    r(0x150b, E82598),
    r(0x10db, E82598),
    r(0x10dd, E82598),
    r(0x10ec, E82598),
    r(0x10f1, E82598),
    r(0x10e1, E82598),
    r(0x10f4, E82598),
    r(0x10f7, E82599),
    r(0x1514, E82599),
    r(0x1517, E82599),
    r(0x10f8, E82599),
    r(0x154f, E82599),
    r(0x10f9, E82599),
    r(0x10fb, E82599),
    r(0x152a, E82599),
    r(0x1529, E82599),
    r(0x1507, E82599),
    r(0x154d, E82599),
    r(0x154a, E82599),
    r(0x1558, E82599),
    r(0x1557, E82599),
    r(0x10fc, E82599),
    r(0x151c, E82599),
    r(0x1528, X540),
    r(0x1560, X540),
    r(0x1563, X550),
    r(0x15d1, X550),
    r(0x15aa, X550emX),
    r(0x15ab, X550emX),
    r(0x15ac, X550emX),
    r(0x15ad, X550emX),
    r(0x15ae, X550emX),
    r(0x15b0, X550emX),
    r(0x15c2, X550emA),
    r(0x15c3, X550emA),
    r(0x15c4, X550emA),
    r(0x15c6, X550emA),
    r(0x15c7, X550emA),
    r(0x15c8, X550emA),
    r(0x15ca, X550emA),
    r(0x15cc, X550emA),
    r(0x15ce, X550emA),
    r(0x15e4, X550emA),
    r(0x15e5, X550emA),
];

controlador::modulo! {
    nombre: "ctl-red-ixgbe",
    familia: Red,
    reglas: REGLAS_IXGBE,
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, identidad: _, dato, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let cap = Capacidades::de(&aparato);
    cap.despertar()?;
    let id = cap.leer16(2)?;
    let generacion = Generacion::de(dato);
    let regs = Registros::bar(&aparato, 0, 0x2_0000).con("los registros del BAR 0")?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let mut chip = Ixgbe::nuevo(regs, generacion, id);
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro(true)", e))?;
    let mut mac = chip.identificar(&mut diario).con(&format!("al identificar el {}", generacion.nombre()))?;
    if !mac_valida(&mac) {
        mac = mac_al_azar();
        diario.avisar(format!("la NVM no tiene una MAC válida: se usa {} al azar", mac_texto(&mac)));
    }
    Ok(tarjeta::arrancar(chip, aparato, avisos, diario, &dma, mac)?)
}
