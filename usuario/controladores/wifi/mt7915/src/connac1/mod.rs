//! Los MT7615, MT7663 y MT7611 (connac1), por PCIe, y el MT7663 también por USB
//! y SDIO. El firmware lleva las balizas; las tasas y el MLME son del servicio
//! `wifi`.

mod chip;
mod control;
mod enlace;
mod firmware;
mod mac;
mod ordenes;
mod regs;
mod sdio;
mod tarjeta;
mod usb;

use alloc::boxed::Box;

use biblioteca::Aparato;
use controlador::buses::sdio::AparatoSdio;
use controlador::buses::usb::AparatoUsb;
use controlador::familias::wifi::ControladorWifi;
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo, Firmware};

fn listo(t: enlace::Enlace, avisos: Avisos, diario: Diario, firmware: Firmware) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let mut chip = chip::Chip::nuevo(t, avisos, diario, firmware);
    if let Err(f) = chip.arrancar() {
        let donde = chip.t.resumen();
        chip.t.detener();
        return Err(f.en(&donde));
    }
    Ok(Box::new(chip))
}

/// Arranca un chip connac1 por PCIe.
pub fn iniciar(aparato: Aparato, id: u16, avisos: Avisos, diario: Diario, firmware: Firmware) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let tarjeta = tarjeta::Tarjeta::abrir(aparato, &avisos, id)?;
    listo(enlace::Enlace::Pcie(tarjeta), avisos, diario, firmware)
}

/// El MT7663 por USB.
pub fn iniciar_usb(aparato: Box<dyn AparatoUsb>, avisos: Avisos, diario: Diario, firmware: Firmware) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let llave = usb::Llave::abrir(aparato, avisos.duplicar()?)?;
    listo(enlace::Enlace::Usb(llave), avisos, diario, firmware)
}

/// El MT7663 por SDIO.
pub fn iniciar_sdio(aparato: Box<dyn AparatoSdio>, avisos: Avisos, diario: Diario, firmware: Firmware) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let tarjeta = sdio::Tarjeta7663::abrir(aparato, &avisos)?;
    listo(enlace::Enlace::Sdio(tarjeta), avisos, diario, firmware)
}
