//! Cargar firmware en un Cypress/Anchor EZ-USB (FX1): su 8051 se detiene, se
//! escribe su memoria con pedidos de control y se echa a andar. El archivo
//! viene en registros `(dirección de 4 bytes, largo de 2, datos)` alineados a
//! 4, y termina en uno de largo cero.

use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido};
use controlador::{Causa, Fallo};

/// El registro que detiene o echa a andar el 8051.
const CPUCS: u16 = 0x7f92;
/// Hasta aquí es memoria interna.
const INTERNA: u32 = 0x1b3f;
const ESCRIBIR_INTERNA: u8 = 0xa0;
const ESCRIBIR_EXTERNA: u8 = 0xa3;
const PLAZO_MS: u32 = 3000;

/// Los registros de un archivo de firmware: dirección y datos.
pub fn registros(imagen: &[u8]) -> Result<Vec<(u32, &[u8])>, Fallo> {
    let malo = || Fallo::nuevo(Causa::FaltaFirmware, "el firmware está cortado o no es de registros");
    let mut salida = Vec::new();
    let mut en = 0usize;
    loop {
        let cabeza = imagen.get(en..en + 6).ok_or_else(malo)?;
        let direccion = u32::from_be_bytes([cabeza[0], cabeza[1], cabeza[2], cabeza[3]]);
        let largo = usize::from(u16::from_be_bytes([cabeza[4], cabeza[5]]));
        if largo == 0 {
            return Ok(salida);
        }
        let datos = imagen.get(en + 6..en + 6 + largo).ok_or_else(malo)?;
        salida.push((direccion, datos));
        en += (6 + largo + 3) & !3;
    }
}

fn escribir(aparato: &dyn AparatoUsb, pedido: u8, direccion: u16, datos: &[u8]) -> Result<(), Fallo> {
    aparato
        .control_salida(Pedido { tipo: 0x40, pedido, valor: direccion, indice: 0 }, datos, PLAZO_MS)
        .map_err(|f| f.en("escribir en la memoria del EZ-USB"))
}

pub fn cargar(aparato: &dyn AparatoUsb, imagen: &[u8]) -> Result<(), Fallo> {
    let registros = registros(imagen)?;
    escribir(aparato, ESCRIBIR_INTERNA, CPUCS, &[0])?;
    for (d, datos) in registros.iter().filter(|(d, _)| *d > INTERNA) {
        escribir(aparato, ESCRIBIR_EXTERNA, *d as u16, datos)?;
    }
    escribir(aparato, ESCRIBIR_INTERNA, CPUCS, &[1])?;
    for (d, datos) in registros.iter().filter(|(d, _)| *d <= INTERNA) {
        escribir(aparato, ESCRIBIR_INTERNA, *d as u16, datos)?;
    }
    escribir(aparato, ESCRIBIR_INTERNA, CPUCS, &[0])
}
