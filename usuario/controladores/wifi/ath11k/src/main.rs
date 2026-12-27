//! Módulo de los Wi-Fi Qualcomm de ath11k por PCIe: QCA6390, WCN6855 (con sus
//! variantes QCA2066 y QCA6698AQ) y QCN9074. El servicio hace la asociación;
//! el firmware agrega, elige tasas y busca.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod dp;
mod pci;

use alloc::boxed::Box;
use alloc::format;

use biblioteca::interfaz::ModoInterrupcion;
use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::pci::Vectores;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};
use qualcomm_wifi::mac::Wifi as Mac;
use qualcomm_wifi::pcie;
use qualcomm_wifi::radio_srng::{Hardware, RadioSrng};
use qualcomm_wifi::srng::Ventana;

use crate::chip::Chip;

/// Número del aviso de la interrupción del chip.
const AVISO: u32 = 1;

controlador::modulo! {
    nombre: "ctl-wifi-ath11k",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x17cb, 0x1101),
        Regla::pci(0x17cb, 0x1103),
        Regla::pci(0x17cb, 0x1104),
    ],
    firmware: &["ath11k/*/*/*"],
    iniciar: iniciar,
}

/// El chip según su identificador y la versión que dice su SoC.
fn elegir(dispositivo: u16, v: &mut Ventana) -> Result<&'static Chip, Fallo> {
    let (mayor, menor) = pcie::version(v);
    let no = || Fallo::no_soportado(&format!("el chip 17cb:{:04x} en su versión {}.{}", dispositivo, mayor, menor));
    match (dispositivo, mayor, menor) {
        (chip::QCN9074, ..) => Ok(&chip::CHIP_QCN9074),
        (chip::QCA6390, 2, _) => Ok(&chip::CHIP_QCA6390),
        (chip::WCN6855, 2, 0x00 | 0x01) => Ok(&chip::CHIP_WCN6855_20),
        (chip::WCN6855, 2, 0x10 | 0x11) => Ok(match pcie::subversion(v) {
            0x1019_a0e1 | 0x1019_b0e1 | 0x1019_c0e1 | 0x1019_d0e1 => &chip::CHIP_QCA2066,
            0x001e_60e1 => &chip::CHIP_QCA6698AQ,
            _ => &chip::CHIP_WCN6855_21,
        }),
        _ => Err(no()),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, identidad, avisos, firmware, mut diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("un ath11k que no sea PCIe"));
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
