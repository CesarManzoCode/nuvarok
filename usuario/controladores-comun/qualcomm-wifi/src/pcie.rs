//! Lo que se toca del aparato PCIe en los chips con anillos SRNG (ath11k y
//! ath12k): el ahorro del enlace, los datos de su interrupción y la versión.

use alloc::format;

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::espera;
use controlador::pci::Capacidades;

use crate::srng::Ventana;

const VERSION_SOC: u32 = 0x224;
const SUBVERSION_SOC: u32 = 0x0191_0010;
const DESPERTAR: u32 = 0x3004;

/// Versión mayor y menor del SoC.
pub fn version(v: &mut Ventana) -> (u32, u32) {
    let x = v.leer32(VERSION_SOC);
    ((x >> 8) & 0xf, x & 0xff)
}

pub fn subversion(v: &mut Ventana) -> u32 {
    v.leer32(SUBVERSION_SOC)
}

/// Sin ahorro del enlace (ASPM): al cargar el firmware el chip no pasa a la
/// imagen principal si el enlace se duerme.
pub fn sin_ahorro(aparato: &Aparato) -> Result<(), Fallo> {
    let caps = Capacidades::de(aparato);
    if let Some(c) = caps.buscar(0x10)? {
        let enlace = caps.leer16(c + 0x10)?;
        caps.escribir16(c + 0x10, enlace & !0x3)?;
    }
    Ok(())
}

/// La dirección y el dato con que el chip pide la interrupción, tal como los
/// dejó el sistema en su capacidad MSI.
pub fn aviso_msi(aparato: &Aparato) -> Result<(u64, u32), Fallo> {
    let caps = Capacidades::de(aparato);
    let c = caps.buscar(0x05)?.ok_or_else(|| Fallo::no_soportado("un chip sin MSI"))?;
    let control = caps.leer16(c + 2)?;
    let bajo = u64::from(caps.leer32(c + 4)?);
    let (alto, dato) = if control & (1 << 7) != 0 {
        (u64::from(caps.leer32(c + 8)?), caps.leer16(c + 12)?)
    } else {
        (0, caps.leer16(c + 8)?)
    };
    if bajo == 0 {
        return Err(Fallo::protocolo(format!("MSI sin dirección (control {:#06x})", control)));
    }
    Ok((bajo | alto << 32, u32::from(dato)))
}

/// Saca al chip del ahorro antes de tocar sus registros.
pub fn despertar(v: &mut Ventana) {
    v.escribir32(DESPERTAR, 1);
    espera::pausa_ms(5);
}
