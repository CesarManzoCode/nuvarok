//! Módulo del Wi-Fi MediaTek MT7921 y sus parientes (MT7902, MT7920, MT7922;
//! AMD RZ608 y RZ616) y de los MT7925 y MT7927 (MT6639; Wi-Fi 7), por PCIe, USB
//! y SDIO. El firmware del chip hace poco: el MLME es del servicio `wifi`.
//!
//! El MT7928 (MT7935) tiene otro DMA y sus archivos de firmware no están en
//! linux-firmware: sus reglas están para decirlo con claridad.

#![no_std]
#![no_main]

extern crate alloc;

mod bus;
mod chip;
mod control;
mod estaciones;
mod llave;
mod ordenes;
mod potencia;
mod regs;
mod sdio;
mod tarjeta;
mod wifi7;
mod wifi7_ordenes;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};

use bus::Transporte;
use chip::Chip;
use llave::Llave;
use sdio::TarjetaSd;
use tarjeta::Tarjeta;

/// Marcas de las reglas: los MT7925 y MT7927 (otro mapa de registros por PCIe),
/// y el chip que se reconoce y no se maneja.
const SIETE: u64 = 7925;
const VEINTISIETE: u64 = 7927;
const SIN_MANEJAR: u64 = 7928;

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
        Regla::sdio(0x037a, 0x7901),
        Regla::sdio(0x037a, 0x7902),
        Regla::pci(0x14c3, 0x7925).dato(SIETE),
        Regla::pci(0x14c3, 0x0717).dato(SIETE),
        llave_usb(0x0e8d, 0x7925),
        llave_usb(0x0846, 0x9050),
        llave_usb(0x0846, 0x9072),
        Regla::pci(0x14c3, 0x7927).dato(VEINTISIETE),
        Regla::pci(0x14c3, 0x6639).dato(VEINTISIETE),
        Regla::pci(0x14c3, 0x0738).dato(VEINTISIETE),
        Regla::pci(0x14c3, 0x7928).dato(SIN_MANEJAR),
        Regla::pci(0x14c3, 0x7935).dato(SIN_MANEJAR),
        llave_usb(0x0e8d, 0x6639),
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
        "mediatek/mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin",
        "mediatek/mt7925/WIFI_RAM_CODE_MT7925_1_1.bin",
        "mediatek/mt7927/WIFI_MT6639_PATCH_MCU_2_1_hdr.bin",
        "mediatek/mt7927/WIFI_RAM_CODE_MT6639_2_1.bin",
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
    if dato == SIN_MANEJAR {
        return Err(Fallo::no_soportado(&format!("{}: el MT7928 de MediaTek (sin su firmware en linux-firmware)", nombre)));
    }
    match aparato {
        AparatoModulo::Pci(a) => {
            let t = Tarjeta::abrir(a, &avisos, dato == SIETE, dato == VEINTISIETE)?;
            listo(Chip::nuevo(t, avisos, diario, firmware))
        }
        AparatoModulo::Sdio(a) => {
            let t = TarjetaSd::abrir(a, &avisos)?;
            listo(Chip::nuevo(t, avisos, diario, firmware))
        }
        otro => {
            let t = Llave::abrir(otro.usb()?, avisos.duplicar()?)?;
            listo(Chip::nuevo(t, avisos, diario, firmware))
        }
    }
}
