//! Módulo del Wi-Fi MediaTek MT76x2 (MT7612, MT7632, MT7662 y MT7602) por PCIe
//! y por USB. El MCU hace poco: el MLME, la elección de tasas y las claves de
//! difusión de un punto de acceso son del servicio.
//!
//! La familia MT76x0 (MT7610, MT7630, MT7650) tiene otra radio y todavía no se
//! maneja: sus reglas están para decirlo con claridad.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod control;
mod eeprom;
mod mac;
mod medio;
mod phy;
mod regs;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};

use chip::Chip;
use eeprom::LeerEeprom;
use medio::{Llave, Medio, Tarjeta};

/// Marca de las reglas de la familia que no se maneja.
const MT76X0: u64 = 7610;

const fn llave(fabricante: u16, producto: u16) -> Regla {
    Regla::usb(fabricante, producto)
}

controlador::modulo! {
    nombre: "ctl-wifi-mt76x",
    familia: Wifi,
    reglas: &[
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
        Regla::pci(0x14c3, 0x7610).dato(MT76X0),
        Regla::pci(0x14c3, 0x7630).dato(MT76X0),
        Regla::pci(0x14c3, 0x7650).dato(MT76X0),
        llave(0x148f, 0x761a).dato(MT76X0),
        llave(0x148f, 0x760a).dato(MT76X0),
        llave(0x0b05, 0x17d1).dato(MT76X0),
        llave(0x0b05, 0x17db).dato(MT76X0),
        llave(0x0df6, 0x0075).dato(MT76X0),
        llave(0x2019, 0xab31).dato(MT76X0),
        llave(0x2001, 0x3d02).dato(MT76X0),
        llave(0x0586, 0x3425).dato(MT76X0),
        llave(0x07b8, 0x7610).dato(MT76X0),
        llave(0x04bb, 0x0951).dato(MT76X0),
        llave(0x057c, 0x8502).dato(MT76X0),
        llave(0x293c, 0x5702).dato(MT76X0),
        llave(0x20f4, 0x806b).dato(MT76X0),
        llave(0x7392, 0xc711).dato(MT76X0),
        llave(0x0df6, 0x0079).dato(MT76X0),
        llave(0x2357, 0x0123).dato(MT76X0),
        llave(0x2357, 0x010b).dato(MT76X0),
        llave(0x2357, 0x0105).dato(MT76X0),
        llave(0x0e8d, 0x7630).dato(MT76X0),
        llave(0x0e8d, 0x7650).dato(MT76X0),
    ],
    firmware: &["mediatek/mt7662.bin", "mediatek/mt7662_rom_patch.bin"],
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
    let Contexto { nombre, aparato, dato, avisos, firmware, diario, .. } = contexto;
    if dato == MT76X0 {
        return Err(Fallo::no_soportado(&format!("{}: los MediaTek MT7610/MT7630/MT7650", nombre)));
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
