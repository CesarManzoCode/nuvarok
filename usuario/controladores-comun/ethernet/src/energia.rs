//! Despertar por red (PME de PCI) y lo que el enlace PCIe dejó habilitado.

use controlador::Fallo;
use controlador::pci::Capacidades;
use controlador::pci::capacidades::id;

/// En la capacidad de energía: control y estado, con PME_En (bit 8) y
/// PME_Status (bit 15, se borra escribiendo 1).
const PMCSR: u32 = 4;
const PME_EN: u16 = 1 << 8;
const PME_ESTADO: u16 = 1 << 15;
/// Control del enlace en la capacidad de PCIe: ASPM en los bits 0 (L0s) y 1 (L1).
const LINKCTL: u32 = 0x10;

/// Pide o quita que el aparato pueda despertar al equipo.
pub fn pme(caps: &Capacidades<'_>, si: bool) -> Result<(), Fallo> {
    let Some(c) = caps.buscar(id::ENERGIA)? else {
        return Err(Fallo::no_soportado("despertar al equipo (sin capacidad de energía PCI)"));
    };
    let v = caps.leer16(c + PMCSR)?;
    let v = v & !PME_EN | PME_ESTADO | if si { PME_EN } else { 0 };
    caps.escribir16(c + PMCSR, v)
}

/// (L0s, L1) tal como quedaron en el enlace.
pub fn aspm(caps: &Capacidades<'_>) -> (bool, bool) {
    match caps.buscar(id::PCIE) {
        Ok(Some(c)) => {
            let v = caps.leer16(c + LINKCTL).unwrap_or(0);
            (v & 1 != 0, v & 2 != 0)
        }
        _ => (false, false),
    }
}
