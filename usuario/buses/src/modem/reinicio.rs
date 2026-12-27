//! El reinicio de un módem PCIe por el ACPI (`_RST`, ACPI 6.5 §7.3.25): el
//! aparato del espacio de nombres que describe su función PCI. El núcleo
//! conserva la configuración PCI a través del método.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use nv::Recurso;
use nv::acpi::AparatoAcpi;

pub fn evaluar(recurso: &Recurso, funcion: u64, metodo: &str) -> Result<(), String> {
    let lista = AparatoAcpi::enumerar(recurso).map_err(|e| format!("enumerar el ACPI: {}", e.nombre()))?;
    let info = lista
        .iter()
        .find(|i| i.tiene & nv::acpi::tiene::PCI != 0 && i.funcion_pci == funcion)
        .ok_or("el ACPI no describe esa función PCI")?;
    let aparato = AparatoAcpi::abrir(recurso, info).map_err(|e| format!("abrir {}: {}", info.ruta(), e.nombre()))?;
    aparato.evaluar(metodo, &[]).map(drop).map_err(|e| format!("{}.{}: {}", info.ruta(), metodo, e.nombre()))
}
