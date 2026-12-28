//! Los MT7996, MT7992 y MT7990 por PCIe (connac3): Wi-Fi 7 de puntos de
//! acceso, manejados como Wi-Fi 6E, sin multienlace. El firmware lleva las
//! balizas y las tasas; el MLME es del servicio `wifi`.

mod chip;
mod control;
mod eeprom;
mod ordenes;
mod regs;
mod tarjeta;

use alloc::boxed::Box;

use biblioteca::Aparato;
use controlador::familias::wifi::ControladorWifi;
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};

/// Arranca un chip connac3; `id` es el de PCI.
pub fn iniciar(
    aparato: Aparato,
    id: u16,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let variante = match id {
        0x7992 => regs::Variante::Mt7992,
        0x7993 => regs::Variante::Mt7990,
        _ => regs::Variante::Mt7996,
    };
    let tarjeta = tarjeta::Tarjeta::abrir(aparato, &avisos, variante)?;
    let mut chip = chip::Chip::nuevo(tarjeta, avisos, diario, firmware);
    if let Err(f) = chip.arrancar() {
        let donde = chip.t.resumen();
        chip.t.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}
