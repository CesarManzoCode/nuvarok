//! La tabla de estructuras de SMBIOS 3 (DMTF DSP0134), que da el firmware junto
//! a ACPI. Se copia en el arranque y la entrega `AcpiTabla` con la firma
//! `_SM3`: hay controladores que necesitan datos del fabricante.

use alloc::vec::Vec;
use core::slice;

use comun::llamadas::{Cache, Error};

use super::tablas::{mapear, suma};
use crate::sinc::Una;

/// Ningún equipo se acerca; una entrada que diga más está rota.
const MAXIMO: usize = 1 << 20;

static TABLA: Una<&'static [u8]> = Una::new();

/// `entrada`: dirección física del punto de entrada de 64 bits, 0 si no hay.
pub fn iniciar(entrada: u64) -> Result<(), Error> {
    if entrada == 0 {
        return Ok(());
    }
    let leer = |fisica: u64, largo: usize| -> Result<&[u8], Error> {
        let v = mapear(fisica, largo, Cache::Normal)?;
        // SEGURIDAD: `mapear` dejó `largo` bytes legibles y no se deshace.
        Ok(unsafe { slice::from_raw_parts(v as *const u8, largo) })
    };
    let e = leer(entrada, 24)?;
    let largo_entrada = usize::from(e[6]);
    if &e[..5] != b"_SM3_" || !(24..=32).contains(&largo_entrada) || suma(leer(entrada, largo_entrada)?) != 0 {
        return Err(Error::FormatoInvalido);
    }
    let largo = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
    let direccion = u64::from_le_bytes([e[16], e[17], e[18], e[19], e[20], e[21], e[22], e[23]]);
    if largo == 0 || largo > MAXIMO {
        return Err(Error::FueraDeRango);
    }
    let origen = leer(direccion, largo)?;
    let mut copia = Vec::new();
    copia.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    copia.extend_from_slice(origen);
    let _ = TABLA.iniciar(copia.leak());
    Ok(())
}

pub fn estructuras() -> Option<&'static [u8]> {
    TABLA.intentar_obtener().copied()
}
