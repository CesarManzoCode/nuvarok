//! Módulo de las llaves y placas USB Realtek 802.11n: 8188CU/8192CU, 8188EU,
//! 8188FU, 8192EU, 8723AU y 8723BU. El controlador es el del crate
//! `realtek-wifi-n`; aquí está el transporte USB y la lista de aparatos.
//!
//! Los 8710BU/8188GU y 8192FU se toman solo para decir que no andan.

#![no_std]
#![no_main]

extern crate alloc;

mod transporte;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};
use realtek_wifi_n::{Chip, Opciones, Realtek};

/// Una placa por su identificador, solo en la interfaz del fabricante: las que
/// además son Bluetooth dejan las otras para su controlador.
const fn wifi(fabricante: u16, producto: u16, chip: u64) -> Regla {
    Regla::usb(fabricante, producto).interfaz_usb(0xff, 0xff, 0xff).dato(chip)
}

controlador::modulo! {
    nombre: "ctl-wifi-realtek-n-usb",
    familia: Wifi,
    reglas: &[
        // 8188CU/8192CU
        wifi(0x0bda, 0x8176, 0),
        wifi(0x0bda, 0x8178, 0),
        wifi(0x0bda, 0x817f, 0),
        wifi(0x0bda, 0x819a, 0),
        wifi(0x0bda, 0x8754, 0),
        wifi(0x0bda, 0x817c, 0),
        wifi(0x0bda, 0x018a, 0),
        wifi(0x0bda, 0x8191, 0),
        wifi(0x0bda, 0x8170, 0),
        wifi(0x0bda, 0x8177, 0),
        wifi(0x0bda, 0x817a, 0),
        wifi(0x0bda, 0x817b, 0),
        wifi(0x0bda, 0x817d, 0),
        wifi(0x0bda, 0x817e, 0),
        wifi(0x0bda, 0x8186, 0),
        wifi(0x0bda, 0x818a, 0),
        wifi(0x0bda, 0x317f, 0),
        wifi(0x0bda, 0x1e1e, 0),
        wifi(0x0bda, 0x5088, 0),
        wifi(0x0bda, 0x2e2e, 0),
        wifi(0x7392, 0x7811, 0),
        wifi(0x7392, 0x7822, 0),
        wifi(0x050d, 0x1004, 0),
        wifi(0x050d, 0x1102, 0),
        wifi(0x050d, 0x11f2, 0),
        wifi(0x050d, 0x2102, 0),
        wifi(0x050d, 0x2103, 0),
        wifi(0x20f4, 0x648b, 0),
        wifi(0x20f4, 0x624d, 0),
        wifi(0x2001, 0x3308, 0),
        wifi(0x2001, 0x330b, 0),
        wifi(0x2001, 0x3307, 0),
        wifi(0x2001, 0x3309, 0),
        wifi(0x2001, 0x330a, 0),
        wifi(0x2001, 0x330d, 0),
        wifi(0x1058, 0x0631, 0),
        wifi(0x04bb, 0x094c, 0),
        wifi(0x04bb, 0x0950, 0),
        wifi(0x06f8, 0xe033, 0),
        wifi(0x06f8, 0xe035, 0),
        wifi(0x07b8, 0x8189, 0),
        wifi(0x07b8, 0x8178, 0),
        wifi(0x0846, 0x9041, 0),
        wifi(0x0846, 0x9043, 0),
        wifi(0x0846, 0x9021, 0),
        wifi(0x0846, 0xf001, 0),
        wifi(0x0b05, 0x17ba, 0),
        wifi(0x0b05, 0x17ab, 0),
        wifi(0x0df6, 0x0052, 0),
        wifi(0x0df6, 0x005c, 0),
        wifi(0x0df6, 0x0061, 0),
        wifi(0x0df6, 0x0070, 0),
        wifi(0x0df6, 0x0077, 0),
        wifi(0x0eb0, 0x9071, 0),
        wifi(0x103c, 0x1629, 0),
        wifi(0x13d3, 0x3357, 0),
        wifi(0x13d3, 0x3358, 0),
        wifi(0x13d3, 0x3359, 0),
        wifi(0x2019, 0x4902, 0),
        wifi(0x2019, 0xab2a, 0),
        wifi(0x2019, 0xab2e, 0),
        wifi(0x2019, 0xed17, 0),
        wifi(0x2019, 0x1201, 0),
        wifi(0x2019, 0xab2b, 0),
        wifi(0x4855, 0x0090, 0),
        wifi(0x4855, 0x0091, 0),
        wifi(0x4856, 0x0091, 0),
        wifi(0x9846, 0x9041, 0),
        wifi(0xcdab, 0x8010, 0),
        wifi(0x04f2, 0xaff7, 0),
        wifi(0x04f2, 0xaff9, 0),
        wifi(0x04f2, 0xaffa, 0),
        wifi(0x04f2, 0xaff8, 0),
        wifi(0x04f2, 0xaffb, 0),
        wifi(0x04f2, 0xaffc, 0),
        wifi(0x0586, 0x341f, 0),
        wifi(0x0789, 0x016d, 0),
        wifi(0x07aa, 0x0056, 0),
        wifi(0x0e66, 0x0019, 0),
        wifi(0x0e66, 0x0020, 0),
        wifi(0x2357, 0x0100, 0),
        // 8188EU
        wifi(0x0bda, 0x8179, 1),
        wifi(0x0bda, 0x0179, 1),
        wifi(0x0bda, 0xffef, 1),
        wifi(0x0df6, 0x0076, 1),
        wifi(0x2001, 0x3311, 1),
        wifi(0x2001, 0x330f, 1),
        wifi(0x2001, 0x3310, 1),
        wifi(0x2001, 0x331b, 1),
        wifi(0x07b8, 0x8179, 1),
        wifi(0x056e, 0x4008, 1),
        wifi(0x2357, 0x010c, 1),
        wifi(0x2357, 0x0111, 1),
        wifi(0x2c4e, 0x0102, 1),
        wifi(0x0b05, 0x18f0, 1),
        wifi(0x7392, 0xb811, 1),
        // 8188FU
        wifi(0x0bda, 0xf179, 2),
        // 8192EU
        wifi(0x0bda, 0x818b, 3),
        wifi(0x0bda, 0x818c, 3),
        wifi(0x2357, 0x0108, 3),
        wifi(0x2357, 0x0109, 3),
        wifi(0x2357, 0x0107, 3),
        wifi(0x2357, 0x0126, 3),
        wifi(0x2001, 0x3319, 3),
        wifi(0x2001, 0x3312, 3),
        wifi(0x2019, 0xab33, 3),
        wifi(0x2c4e, 0x0100, 3),
        wifi(0x2c4e, 0x0104, 3),
        // 8723AU
        wifi(0x0bda, 0x8724, 4),
        wifi(0x0bda, 0x1724, 4),
        wifi(0x0bda, 0x0724, 4),
        // 8723BU
        wifi(0x0bda, 0xb720, 5),
        wifi(0x7392, 0xa611, 5),
        // 8710BU/8188GU
        wifi(0x0bda, 0xb711, 6),
        wifi(0x0bda, 0x2005, 6),
        // 8192FU
        wifi(0x0bda, 0xf192, 7),
        wifi(0x0bda, 0x318b, 7),
        wifi(0x0b05, 0x18f1, 7),
        wifi(0x7392, 0xb722, 7),
        wifi(0x2357, 0x0135, 7),
        wifi(0x2001, 0x3328, 7),
    ],
    firmware: &[
        "rtlwifi/rtl8192cufw_TMSC.bin",
        "rtlwifi/rtl8192cufw_A.bin",
        "rtlwifi/rtl8192cufw_B.bin",
        "rtlwifi/rtl8188eufw.bin",
        "rtlwifi/rtl8188fufw.bin",
        "rtlwifi/rtl8192eu_nic.bin",
        "rtlwifi/rtl8723aufw_A.bin",
        "rtlwifi/rtl8723aufw_B.bin",
        "rtlwifi/rtl8723aufw_B_NoBT.bin",
        "rtlwifi/rtl8723bu_nic.bin",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, diario, .. } = contexto;
    let chip = match dato {
        0 => Chip::R8192C,
        1 => Chip::R8188E,
        2 => Chip::R8188F,
        3 => Chip::R8192E,
        4 => Chip::R8723A,
        5 => Chip::R8723B,
        6 => return Err(Fallo::no_soportado("el 8710BU/8188GU (todavía)")),
        _ => return Err(Fallo::no_soportado("el 8192FU (todavía)")),
    };
    let usb = transporte::Usb::nuevo(aparato.usb()?, avisos)?;
    let mut diario = diario;
    diario.anotar(alloc::format!("USB a velocidad {:?}, {} salidas", usb.velocidad(), realtek_wifi_n::Bus::salidas(&usb)));
    let placa = Realtek::nuevo(usb, chip, Opciones { firmware, diario, modelo: "USB" })?;
    Ok(Box::new(placa))
}
