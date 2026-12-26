//! Módulo del Wi-Fi MediaTek MT7921 y sus parientes (MT7902, MT7920, MT7922;
//! AMD RZ608 y RZ616), por PCIe y por USB. El firmware del chip hace poco: el
//! MLME es del servicio `wifi`.
//!
//! La familia MT7925 (Wi-Fi 7) tiene otro idioma de MCU y todavía no se maneja:
//! sus reglas están para decirlo con claridad.

#![no_std]
#![no_main]

extern crate alloc;

mod bus;
mod chip;
mod control;
mod estaciones;
mod llave;
mod ordenes;
mod regs;
mod tarjeta;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};

use bus::Transporte;
use chip::Chip;
use llave::Llave;
use tarjeta::Tarjeta;

/// Marca de las reglas de los chips que se reconocen y no se manejan.
const WIFI_7: u64 = 7925;

/// Una interfaz USB del fabricante.
const fn llave_usb(fabricante: u16, producto: u16) -> Regla {
    Regla::usb(fabricante, producto).interfaz_usb(0xff, 0xff, 0xff)
}

controlador::modulo! {
    nombre: "ctl-wifi-mt792x",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x14c3, 0x7961),
        Regla::pci(0x14c3, 0x7922),
        Regla::pci(0x14c3, 0x0608),
        Regla::pci(0x14c3, 0x0616),
        Regla::pci(0x14c3, 0x7920),
        Regla::pci(0x14c3, 0x7902),
        Regla::pci(0x0b48, 0x7922),
        llave_usb(0x0e8d, 0x7961),
        llave_usb(0x0e8d, 0x7902),
        llave_usb(0x3574, 0x6211),
        llave_usb(0x0846, 0x9060),
        llave_usb(0x0846, 0x9065),
        llave_usb(0x35bc, 0x0107),
        Regla::pci(0x14c3, 0x7925).dato(WIFI_7),
        Regla::pci(0x14c3, 0x0717).dato(WIFI_7),
        Regla::pci(0x14c3, 0x7927).dato(WIFI_7),
        Regla::pci(0x14c3, 0x6639).dato(WIFI_7),
        Regla::pci(0x14c3, 0x0738).dato(WIFI_7),
        Regla::pci(0x14c3, 0x7928).dato(WIFI_7),
        Regla::pci(0x14c3, 0x7935).dato(WIFI_7),
        llave_usb(0x0e8d, 0x6639).dato(WIFI_7),
        llave_usb(0x0e8d, 0x7925).dato(WIFI_7),
        llave_usb(0x0846, 0x9050).dato(WIFI_7),
        llave_usb(0x0846, 0x9072).dato(WIFI_7),
    ],
    firmware: &[
        "mediatek/WIFI_MT7961_patch_mcu_1_2_hdr.bin",
        "mediatek/WIFI_RAM_CODE_MT7961_1.bin",
        "mediatek/WIFI_MT7961_patch_mcu_1a_2_hdr.bin",
        "mediatek/WIFI_RAM_CODE_MT7961_1a.bin",
        "mediatek/WIFI_MT7922_patch_mcu_1_1_hdr.bin",
        "mediatek/WIFI_RAM_CODE_MT7922_1.bin",
        "mediatek/WIFI_MT7902_patch_mcu_1_1_hdr.bin",
        "mediatek/WIFI_RAM_CODE_MT7902_1.bin",
    ],
    iniciar: iniciar,
}

/// Carga el firmware y entrega el controlador con la radio apagada.
fn listo<T: Transporte>(mut chip: Chip<T>) -> Result<Box<dyn ControladorWifi>, Fallo> {
    if let Err(f) = chip.arrancar() {
        let donde = chip.t.resumen();
        chip.t.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { nombre, aparato, dato, avisos, firmware, diario, .. } = contexto;
    if dato == WIFI_7 {
        return Err(Fallo::no_soportado(&format!("{}: el Wi-Fi 7 de MediaTek (MT7925/MT7927)", nombre)));
    }
    match aparato {
        AparatoModulo::Pci(a) => {
            let t = Tarjeta::abrir(a, &avisos)?;
            listo(Chip::nuevo(t, avisos, diario, firmware))
        }
        otro => {
            let t = Llave::abrir(otro.usb()?, avisos.duplicar()?)?;
            listo(Chip::nuevo(t, avisos, diario, firmware))
        }
    }
}
