//! Módulo de los Wi-Fi Qualcomm Atheros de ath10k por PCIe: QCA988x, QCA9887,
//! QCA6174, QCA9377, QCA99x0, QCA9984 y QCA9888. El servicio hace la
//! asociación; el firmware agrega, elige tasas y busca.

#![no_std]
#![no_main]

extern crate alloc;

mod ce;
mod fw;
mod htt;
mod hw;
mod pci;
mod radio;
mod wmi;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};
use qualcomm_wifi::bmi;
use qualcomm_wifi::mac::Wifi as Mac;

/// Número del aviso de la interrupción del chip.
const AVISO: u32 = 1;

controlador::modulo! {
    nombre: "ctl-wifi-ath10k",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x168c, 0x003c),
        Regla::pci(0x168c, 0x0041),
        Regla::pci(0x168c, 0x003e),
        Regla::pci(0x168c, 0x0040),
        Regla::pci(0x168c, 0x0056),
        Regla::pci(0x168c, 0x0046),
        Regla::pci(0x168c, 0x0042),
        Regla::pci(0x168c, 0x0050),
        Regla::pci(0x0777, 0x11ac),
    ],
    firmware: &["ath10k/*/*/*"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, identidad, avisos, firmware, mut diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::no_soportado("un ath10k que no sea PCIe"));
    };
    let v = identidad.valores.map(|v| v as u16);
    let (vendedor, dispositivo) = (v[0], v[1]);
    let Some(familia) = hw::familia_de(dispositivo) else {
        return Err(Fallo::no_soportado(&format!("el chip {:04x}:{:04x}", vendedor, dispositivo)));
    };
    // Lo que vale el estado del reloj con el chip despierto.
    let despierto = match dispositivo {
        0x0056 => 3,
        _ if familia == hw::Familia::Ar99x0 => 7,
        _ => 3,
    };
    let mut pci = pci::Pci::nuevo(aparato, familia, despierto)?;
    pci.avisos(&avisos, AVISO)?;

    // La versión la dice la ROM, así que hay que arrancarla para elegir.
    pci.reiniciar()?;
    let revision = (pci.id_chip() >> 8) & 0xf;
    pci.iniciar_motores()?;
    let info = bmi::info(&mut pci);
    pci.soltar_motores();
    let info = info?;
    let Some(chip) = hw::elegir(dispositivo, revision, info.version) else {
        let _ = pci.detener();
        return Err(Fallo::no_soportado(&format!(
            "el chip {:04x}:{:04x} con revisión {} y ROM {:#010x}",
            vendedor, dispositivo, revision, info.version
        )));
    };
    diario.anotar(format!("{} (revisión {}, ROM {:#010x})", chip.nombre, revision, info.version));
    let imagen = fw::Imagen::cargar(&firmware, chip.carpeta)?;
    let radio = radio::Ath10k::nuevo(pci, chip, imagen, firmware, (v[0], v[1], v[2], v[3]), diario)?;
    Ok(Box::new(Mac::nuevo(radio)))
}
