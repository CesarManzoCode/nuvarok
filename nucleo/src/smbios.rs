//! Las estructuras SMBIOS 3 del firmware (DMTF DSP0134): marca, modelo y placa
//! del equipo. Se copian al arrancar, antes de que nadie toque esa memoria, y se
//! entregan con `EquipoSmbios`.

use alloc::boxed::Box;

use comun::llamadas::Error;

use crate::memoria::{self, DirFisica};
use crate::sinc::Una;

/// Lo más que se copia.
const MAXIMO: usize = 256 * 1024;
/// El punto de entrada de la versión 3 mide 0x18 bytes.
const LARGO_ENTRADA: usize = 0x18;

static TABLA: Una<Box<[u8]>> = Una::new();

pub fn tabla() -> Option<&'static [u8]> {
    TABLA.intentar_obtener().map(|t| &t[..])
}

/// `base..base + largo` del mapa directo.
fn fisica(base: u64, largo: usize) -> Result<&'static [u8], Error> {
    if base == 0 || !memoria::esta_en_mapa_directo(DirFisica(base), largo as u64) {
        return Err(Error::FueraDeRango);
    }
    // SEGURIDAD: está en el mapa directo y es memoria del firmware, que no cambia.
    Ok(unsafe { core::slice::from_raw_parts(memoria::fisica_a_virtual(DirFisica(base)), largo) })
}

/// `entrada`: la dirección del punto de entrada; 0 si el firmware no lo da.
pub fn iniciar(entrada: u64) -> Result<(), Error> {
    if entrada == 0 {
        return Ok(());
    }
    let e = fisica(entrada, LARGO_ENTRADA)?;
    let largo = usize::from(e[6]).min(LARGO_ENTRADA);
    let suma = e[..largo].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    if &e[..5] != b"_SM3_" || suma != 0 {
        return Err(Error::FormatoInvalido);
    }
    let mut palabra = [0u8; 4];
    palabra.copy_from_slice(&e[0x0c..0x10]);
    let mut direccion = [0u8; 8];
    direccion.copy_from_slice(&e[0x10..0x18]);
    let largo = (u32::from_le_bytes(palabra) as usize).min(MAXIMO);
    let t = fisica(u64::from_le_bytes(direccion), largo)?;
    let _ = TABLA.iniciar(Box::from(t));
    Ok(())
}
