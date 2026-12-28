//! Módulo de los Wi-Fi 7 Qualcomm de ath12k por PCIe: WCN7850 y QCN9274. El
//! servicio hace la asociación; el firmware agrega, elige tasas y busca. Usa un
//! solo enlace: no hay multienlace.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod dp;
mod monitor;

use alloc::boxed::Box;
use alloc::format;

use biblioteca::interfaz::ModoInterrupcion;
use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::pci::Vectores;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};
use qualcomm_wifi::mac::Wifi as Mac;
use qualcomm_wifi::radio_srng::{Hardware, RadioSrng};
use qualcomm_wifi::srng::Ventana;

use crate::chip::Chip;

/// Número del aviso de la interrupción del chip.
const AVISO: u32 = 1;
/// Dónde dice el SoC su versión: la mayor en los bits 8 a 11.
const VERSION_SOC: u32 = 0x01b0_0000;

controlador::modulo! {
    nombre: "ctl-wifi-ath12k",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x17cb, 0x1107),
        Regla::pci(0x17cb, 0x1109),
    ],
    firmware: &["ath12k/*/*/*"],
    iniciar: iniciar,
}

/// El chip según su identificador y la versión que dice su SoC.
fn elegir(dispositivo: u16, v: &mut Ventana) -> Result<&'static Chip, Fallo> {
    let x = v.leer32(VERSION_SOC);
    if x == u32::MAX {
        return Err(Fallo::ausente("el chip al leer su versión"));
    }
    let (mayor, menor) = ((x >> 8) & 0xf, (x >> 4) & 0xf);
    match (dispositivo, mayor) {
        (chip::WCN7850, 2) => Ok(&chip::CHIP_WCN7850),
        (chip::QCN9274, 2) => Ok(&chip::CHIP_QCN9274),
        // El QCN9274 hw1.0 tiene otros registros y no hay firmware suyo.
        _ => Err(Fallo::no_soportado(&format!("el chip 17cb:{:04x} en su versión {}.{}", dispositivo, mayor, menor))),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, identidad, avisos, firmware, mut diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("un ath12k que no sea PCIe"));
    };
    let v = identidad.valores.map(|v| v as u16);
    let mut ventana = Ventana::nueva(&aparato)?;
    let chip = elegir(v[1], &mut ventana)?;
    diario.anotar(format!("{} (17cb:{:04x}, subsistema {:04x}:{:04x})", chip.equipo().nombre, v[1], v[2], v[3]));
    // Un solo MSI: todos los anillos avisan por él.
    let vectores = Vectores::pedir_de(&aparato, &avisos, AVISO, 1, 1, &[ModoInterrupcion::Msi])?;
    let radio = RadioSrng::nuevo(aparato, ventana, chip, vectores, firmware, (v[0], v[1], v[2], v[3]), diario)?;
    Ok(Box::new(Mac::nuevo(radio)))
}
