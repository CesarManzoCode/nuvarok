//! Controlador UFS (UFSHCI 1.1 a 4.0) por PCI o anunciado por ACPI.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::buses::acpi::Recurso;
use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{AparatoModulo, Con, Contexto, Fallo, Regla};

mod anfitrion;
mod aparato;
mod cola;
mod reg;
mod unidades;

controlador::modulo! {
    nombre: "ctl-almacenamiento-ufs",
    familia: Almacenamiento,
    reglas: &[
        Regla::pci(0x1b36, 0x0013),
        Regla::pci(0x144d, 0xc00c),
        Regla::pci(0x8086, 0x9dfa), Regla::pci(0x8086, 0x4b41), Regla::pci(0x8086, 0x4b43),
        Regla::pci(0x8086, 0x98fa), Regla::pci(0x8086, 0x51ff), Regla::pci(0x8086, 0x54ff),
        Regla::pci(0x8086, 0x7e47), Regla::pci(0x8086, 0xa847), Regla::pci(0x8086, 0x7747),
        Regla::pci(0x8086, 0xe447), Regla::pci(0x8086, 0x4d47), Regla::pci(0x8086, 0xd335),
        Regla::pci(0x1022, 0x1b29),
        Regla::acpi("QCOM24A5"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(c: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, diario, .. } = c;
    let aparato = match aparato {
        AparatoModulo::Pci(a) => a,
        AparatoModulo::Acpi(a) => {
            // `_PS0` es opcional: sin él, el aparato ya está encendido.
            let _ = a.fijar_energia(0);
            let n = a.recursos()?.iter().position(|r| matches!(r, Recurso::Memoria { .. }));
            let n = n.ok_or_else(|| Fallo::protocolo(alloc::format!("{} no describe sus registros", a.ruta())))?;
            let registros = a.registros(n)?;
            let dma = a.dma(bits(&registros))?;
            return Ok(Box::new(unidades::Ufs::nuevo(registros, dma, false, false, diario, Some(a))?));
        }
        _ => return Err(Fallo::no_soportado("se esperaba un aparato PCI o ACPI")),
    };
    let ids = aparato.config_leer(0, 4).con("AparatoConfigLeer(0)")? as u32;
    let (fabricante, id) = (ids as u16, (ids >> 16) as u16);
    let intel = fabricante == 0x8086;
    // EHL, LKF y ADL tienen roto el hibern8 automático.
    let sin_ahit = intel && matches!(id, 0x4b41 | 0x4b43 | 0x98fa | 0x51ff | 0x54ff);
    let cfg = Capacidades::de(&aparato);
    // Sin interrupción de línea: aquí se sondea.
    let orden = cfg.leer16(0x04)?;
    cfg.escribir16(0x04, orden | 0x400)?;
    let registros = Registros::bar(&aparato, 0, reg::LARGO)?;
    let dma = Dma::nuevo(&aparato, bits(&registros))?;
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    Ok(Box::new(unidades::Ufs::nuevo(registros, dma, intel, sin_ahit, diario, None)?))
}

/// Bits de dirección que sabe dar el anfitrión.
fn bits(registros: &Registros) -> u32 {
    if registros.leer32(reg::CAP) & reg::cap::DIR64 != 0 { 64 } else { 32 }
}
