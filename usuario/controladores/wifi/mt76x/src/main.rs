//! Módulo del Wi-Fi MediaTek MT76x2 (MT7612, MT7632, MT7662 y MT7602) y MT76x0,
//! por PCIe y por USB, y MT7603 por PCIe (`m7603`, otro MAC). El MCU hace poco: el MLME, la elección de tasas y las claves de
//! difusión de un punto de acceso son del servicio.
//!
//! La familia MT76x0 (MT7610, MT7630, MT7650; una sola antena) comparte el MAC
//! y el MCU, y tiene su propia radio (`x0`).

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod control;
mod eeprom;
mod m7603;
mod mac;
mod medio;
mod phy;
mod radar;
mod regs;
mod tablas0;
mod x0;

use alloc::boxed::Box;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};

use chip::Chip;
use eeprom::LeerEeprom;
use medio::{Llave, Medio, Tarjeta};

/// Marca de la regla del MT7603, que va por otro camino.
const MT7603: u64 = 0x7603;

const fn llave(fabricante: u16, producto: u16) -> Regla {
    Regla::usb(fabricante, producto)
}

controlador::modulo! {
    nombre: "ctl-wifi-mt76x",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x14c3, 0x7603).dato(MT7603),
        Regla::pci(0x14c3, 0x7662),
        Regla::pci(0x14c3, 0x7612),
        Regla::pci(0x14c3, 0x7602),
        llave(0x0b05, 0x1833),
        llave(0x0b05, 0x17eb),
        llave(0x0b05, 0x180b),
        llave(0x0e8d, 0x7612),
        llave(0x057c, 0x8503),
        llave(0x7392, 0xb711),
        llave(0x056e, 0x400a),
        llave(0x0e8d, 0x7632),
        llave(0x0471, 0x2126),
        llave(0x0471, 0x7600),
        llave(0x2c4e, 0x0103),
        llave(0x0846, 0x9014),
        llave(0x0846, 0x9053),
        llave(0x045e, 0x02e6),
        llave(0x045e, 0x02fe),
        llave(0x2357, 0x0137),
        Regla::pci(0x14c3, 0x7610),
        Regla::pci(0x14c3, 0x7630),
        Regla::pci(0x14c3, 0x7650),
        llave(0x148f, 0x7610),
        llave(0x13b1, 0x003e),
        llave(0x0e8d, 0x7610),
        llave(0x7392, 0xa711),
        llave(0x148f, 0x761a),
        llave(0x148f, 0x760a),
        llave(0x0b05, 0x17d1),
        llave(0x0b05, 0x17db),
        llave(0x0df6, 0x0075),
        llave(0x2019, 0xab31),
        llave(0x2001, 0x3d02),
        llave(0x0586, 0x3425),
        llave(0x07b8, 0x7610),
        llave(0x04bb, 0x0951),
        llave(0x057c, 0x8502),
        llave(0x293c, 0x5702),
        llave(0x20f4, 0x806b),
        llave(0x7392, 0xc711),
        llave(0x0df6, 0x0079),
        llave(0x2357, 0x0123),
        llave(0x2357, 0x010b),
        llave(0x2357, 0x0105),
        llave(0x0e8d, 0x7630),
        llave(0x0e8d, 0x7650),
    ],
    firmware: &[
        "mediatek/mt7662.bin",
        "mediatek/mt7662_rom_patch.bin",
        "mediatek/mt7610e.bin",
        "mediatek/mt7610u.bin",
        "mediatek/mt7650e.bin",
        "mt7603_e1.bin",
        "mt7603_e2.bin",
    ],
    iniciar: iniciar,
}

fn listo<M: Medio + LeerEeprom>(mut chip: Chip<M>) -> Result<Box<dyn ControladorWifi>, Fallo> {
    if let Err(f) = chip.arrancar() {
        let donde = chip.m.resumen();
        chip.m.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware, diario, .. } = contexto;
    if dato == MT7603 {
        return match aparato {
            AparatoModulo::Pci(a) => m7603::iniciar(a, avisos, diario, firmware),
            _ => Err(Fallo::no_soportado("el MT7603 fuera de PCIe")),
        };
    }
    match aparato {
        AparatoModulo::Pci(a) => {
            let m = Tarjeta::abrir(a, &avisos)?;
            listo(Chip::nuevo(m, avisos, diario, firmware))
        }
        otro => {
            let m = Llave::abrir(otro.usb()?, avisos.duplicar()?)?;
            listo(Chip::nuevo(m, avisos, diario, firmware))
        }
    }
}
