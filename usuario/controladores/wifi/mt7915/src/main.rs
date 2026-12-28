//! Módulo de los Wi-Fi MediaTek de puntos de acceso, por PCIe: MT7915 y
//! MT7916 (MT7906), los anteriores MT7615, MT7663 y MT7611 (en `connac1`, con
//! el MT7663 también por USB y SDIO) y los MT7996, MT7992 y MT7990 (en
//! `connac3`). El MLME es del servicio `wifi`.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod connac1;
mod connac3;
mod control;
mod ordenes;
mod radar;
mod regs;
mod tarjeta;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::wifi::{ControladorWifi, Wifi};
use controlador::modulo::AparatoModulo;
use controlador::{Contexto, Fallo, Regla};

use chip::Chip;
use tarjeta::Tarjeta;

/// La marca de las reglas de la segunda función PCIe de un chip.
const SEGUNDA_FUNCION: u64 = 1;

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
        Regla::pci(0x14c3, 0x7990).dato(0x7990),
        Regla::pci(0x14c3, 0x7992).dato(0x7992),
        Regla::pci(0x14c3, 0x7993).dato(0x7993),
        Regla::pci(0x14c3, 0x7991).dato(SEGUNDA_FUNCION),
        Regla::pci(0x14c3, 0x799a).dato(SEGUNDA_FUNCION),
        Regla::pci(0x14c3, 0x799b).dato(SEGUNDA_FUNCION),
        // El MT7663 por USB y SDIO.
        Regla::usb(0x0e8d, 0x7663).interfaz_usb(0xff, 0xff, 0xff),
        Regla::usb(0x043e, 0x310c).interfaz_usb(0xff, 0xff, 0xff),
        Regla::sdio(0x037a, 0x7603),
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
        "mediatek/mt7996/mt7996_rom_patch.bin",
        "mediatek/mt7996/mt7996_wm.bin",
        "mediatek/mt7996/mt7996_dsp.bin",
        "mediatek/mt7996/mt7996_wa.bin",
        "mediatek/mt7996/mt7996_rom_patch_233.bin",
        "mediatek/mt7996/mt7996_wm_233.bin",
        "mediatek/mt7996/mt7996_wa_233.bin",
        "mediatek/mt7996/mt7992_rom_patch.bin",
        "mediatek/mt7996/mt7992_wm.bin",
        "mediatek/mt7996/mt7992_dsp.bin",
        "mediatek/mt7996/mt7992_wa.bin",
        "mediatek/mt7996/mt7992_rom_patch_23.bin",
        "mediatek/mt7996/mt7992_wm_23.bin",
        "mediatek/mt7996/mt7992_dsp_23.bin",
        "mediatek/mt7996/mt7992_wa_23.bin",
        "mediatek/mt7996/mt7990_rom_patch.bin",
        "mediatek/mt7996/mt7990_wm.bin",
        "mediatek/mt7996/mt7996_eeprom.bin",
        "mediatek/mt7996/mt7996_eeprom_2i5i6i.bin",
        "mediatek/mt7996/mt7996_eeprom_233.bin",
        "mediatek/mt7996/mt7996_eeprom_233_2i5i6i.bin",
        "mediatek/mt7996/mt7992_eeprom.bin",
        "mediatek/mt7996/mt7992_eeprom_2i5i.bin",
        "mediatek/mt7996/mt7992_eeprom_2i5e.bin",
        "mediatek/mt7996/mt7992_eeprom_23.bin",
        "mediatek/mt7996/mt7992_eeprom_23_2i5i.bin",
        "mediatek/mt7996/mt7990_eeprom.bin",
        "mediatek/mt7996/mt7990_eeprom_2i5i.bin",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { nombre, aparato, dato, avisos, firmware, diario, .. } = contexto;
    if dato == SEGUNDA_FUNCION {
        let que = "la segunda función PCIe del chip (la primera lo maneja)";
        return Err(Fallo::no_soportado(&format!("{}: {}", nombre, que)));
    }
    let aparato = match aparato {
        AparatoModulo::Pci(a) => a,
        AparatoModulo::Sdio(a) => return connac1::iniciar_sdio(a, avisos, diario, firmware),
        otro => return connac1::iniciar_usb(otro.usb()?, avisos, diario, firmware),
    };
    if matches!(dato, 0x7615 | 0x7663 | 0x7611) {
        return connac1::iniciar(aparato, dato as u16, avisos, diario, firmware);
    }
    if matches!(dato, 0x7990 | 0x7992 | 0x7993) {
        return connac3::iniciar(aparato, dato as u16, avisos, diario, firmware);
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
