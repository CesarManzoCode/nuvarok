//! Los MT7615, MT7663 y MT7611 por PCIe (connac1). El firmware lleva las
//! balizas; las tasas y el MLME son del servicio `wifi`.

mod chip;
mod control;
mod firmware;
mod mac;
mod ordenes;
mod regs;
mod tarjeta;

use alloc::boxed::Box;

use biblioteca::Aparato;
use controlador::familias::wifi::ControladorWifi;
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};

/// Arranca un chip connac1.
pub fn iniciar(
    aparato: Aparato,
    id: u16,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let tarjeta = tarjeta::Tarjeta::abrir(aparato, &avisos, id)?;
    let mut chip = chip::Chip::nuevo(tarjeta, avisos, diario, firmware);
    if let Err(f) = chip.arrancar() {
        let donde = chip.t.resumen();
        chip.t.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}
