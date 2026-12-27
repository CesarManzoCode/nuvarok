//! Módulo de las placas PCI Express Realtek 802.11n: 8188CE, 8192CE, 8188EE,
//! 8192EE, 8723AE y 8723BE. El controlador es el del crate `realtek-wifi-n`;
//! aquí está el transporte PCI Express y la lista de aparatos.
//!
//! Las 8192SE y 8192DE se toman solo para decir que no andan.

#![no_std]
#![no_main]

extern crate alloc;

mod transporte;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};
use realtek_wifi_n::{Chip, Opciones, Realtek};

/// El fabricante de Realtek en PCI.
const REALTEK: u16 = 0x10ec;

controlador::modulo! {
    nombre: "ctl-wifi-realtek-n-pcie",
    familia: Wifi,
    reglas: &[
        // 8188CE y 8192CE.
        Regla::pci(REALTEK, 0x8191).dato(0),
        Regla::pci(REALTEK, 0x8178).dato(0),
        Regla::pci(REALTEK, 0x8177).dato(0),
        Regla::pci(REALTEK, 0x8176).dato(0),
        // 8188EE, 8192EE, 8723AE y 8723BE.
        Regla::pci(REALTEK, 0x8179).dato(1),
        Regla::pci(REALTEK, 0x818b).dato(3),
        Regla::pci(REALTEK, 0x8723).dato(4),
        Regla::pci(REALTEK, 0xb723).dato(5),
        // 8192SE.
        Regla::pci(REALTEK, 0x8192).dato(6),
        Regla::pci(REALTEK, 0x8171).dato(6),
        Regla::pci(REALTEK, 0x8172).dato(6),
        Regla::pci(REALTEK, 0x8173).dato(6),
        Regla::pci(REALTEK, 0x8174).dato(6),
        // 8192DE.
        Regla::pci(REALTEK, 0x8193).dato(7),
        Regla::pci(REALTEK, 0x002b).dato(7),
    ],
    firmware: &[
        "rtlwifi/rtl8192cfw.bin",
        "rtlwifi/rtl8192cfwU.bin",
        "rtlwifi/rtl8192cfwU_B.bin",
        "rtlwifi/rtl8188efw.bin",
        "rtlwifi/rtl8192eefw.bin",
        "rtlwifi/rtl8723fw.bin",
        "rtlwifi/rtl8723fw_B.bin",
        "rtlwifi/rtl8723befw_36.bin",
        "rtlwifi/rtl8723befw.bin",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, diario, .. } = contexto;
    let chip = match dato {
        0 => Chip::R8192C,
        1 => Chip::R8188E,
        3 => Chip::R8192E,
        4 => Chip::R8723A,
        5 => Chip::R8723B,
        6 => return Err(Fallo::no_soportado("el 8192SE (todavía)")),
        _ => return Err(Fallo::no_soportado("el 8192DE (todavía)")),
    };
    let pcie = transporte::Pcie::nuevo(aparato.pci()?, avisos, chip)?;
    let placa = Realtek::nuevo(pcie, chip, Opciones { firmware, diario, modelo: "PCI Express" })?;
    Ok(Box::new(placa))
}
