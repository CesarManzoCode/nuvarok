//! Módulo de los Wi-Fi MediaTek de puntos de acceso, por PCIe: MT7915 y
//! MT7916 (MT7906), con control de tasas en el firmware, y los anteriores
//! MT7615, MT7663 y MT7611 (en `connac1`). El MLME es del servicio `wifi`.
//!
//! Los MT7996 hablan otro idioma y no se manejan: sus reglas están para
//! decirlo con claridad.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod connac1;
mod control;
mod ordenes;
mod regs;
mod tarjeta;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::{Contexto, Fallo, Regla};

use chip::Chip;
use tarjeta::Tarjeta;

/// Marcas de las reglas de lo que se reconoce y no se maneja.
const SEGUNDA_FUNCION: u64 = 1;
const MT7996: u64 = 7996;

controlador::modulo! {
    nombre: "ctl-wifi-mt7915",
    familia: Wifi,
    reglas: &[
        Regla::pci(0x14c3, 0x7915).dato(0x7915),
        Regla::pci(0x14c3, 0x7906).dato(0x7906),
        // La otra función PCIe de los MT7916: solo suma colas de datos.
        Regla::pci(0x14c3, 0x7916).dato(SEGUNDA_FUNCION),
        Regla::pci(0x14c3, 0x790a).dato(SEGUNDA_FUNCION),
        Regla::pci(0x14c3, 0x7615).dato(0x7615),
        Regla::pci(0x14c3, 0x7663).dato(0x7663),
        Regla::pci(0x14c3, 0x7611).dato(0x7611),
        Regla::pci(0x14c3, 0x7990).dato(MT7996),
        Regla::pci(0x14c3, 0x7991).dato(MT7996),
        Regla::pci(0x14c3, 0x7992).dato(MT7996),
        Regla::pci(0x14c3, 0x799a).dato(MT7996),
        Regla::pci(0x14c3, 0x7993).dato(MT7996),
        Regla::pci(0x14c3, 0x799b).dato(MT7996),
    ],
    firmware: &[
        "mediatek/mt7915_rom_patch.bin",
        "mediatek/mt7915_wm.bin",
        "mediatek/mt7915_wa.bin",
        "mediatek/mt7915_eeprom.bin",
        "mediatek/mt7915_eeprom_dbdc.bin",
        "mediatek/mt7916_rom_patch.bin",
        "mediatek/mt7916_wm.bin",
        "mediatek/mt7916_wa.bin",
        "mediatek/mt7916_eeprom.bin",
        "mediatek/mt7615_rom_patch.bin",
        "mediatek/mt7615_n9.bin",
        "mediatek/mt7615_cr4.bin",
        "mediatek/mt7663pr2h_rebb.bin",
        "mediatek/mt7663_n9_rebb.bin",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { nombre, aparato, dato, avisos, firmware, diario, .. } = contexto;
    let sin = match dato {
        SEGUNDA_FUNCION => Some("la segunda función PCIe de un MT7916 (la primera maneja el chip)"),
        MT7996 => Some("el Wi-Fi 7 de punto de acceso de MediaTek (MT7996, MT7992, MT7990)"),
        _ => None,
    };
    if let Some(que) = sin {
        return Err(Fallo::no_soportado(&format!("{}: {}", nombre, que)));
    }
    let aparato = aparato.pci()?;
    if matches!(dato, 0x7615 | 0x7663 | 0x7611) {
        return connac1::iniciar(aparato, dato as u16, avisos, diario, firmware);
    }
    let tarjeta = Tarjeta::abrir(aparato, &avisos, dato as u16)?;
    let mut chip = Chip::nuevo(tarjeta, avisos, diario, firmware);
    if let Err(f) = chip.arrancar() {
        let donde = chip.t.resumen();
        chip.t.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}
