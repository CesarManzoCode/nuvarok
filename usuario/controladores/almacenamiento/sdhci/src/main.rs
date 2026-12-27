//! `ctl-almacenamiento-sdhci`: los controladores de tarjetas SD y eMMC que
//! siguen la norma SDHCI, en PCI o anunciados por ACPI. El protocolo de las
//! tarjetas lo pone `sdmmc`; aquí va el controlador.

#![no_std]
#![no_main]

extern crate alloc;

mod chips;
mod host;
mod registros;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::almacenamiento::{Almacenamiento, Aviso, ControladorAlmacenamiento};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::pci::{Capacidades as Configuracion, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Contexto, Fallo, Regla};
use sdmmc::{Anfitrion, Tarjetas};

use chips::{Chip, rareza};
use host::{Armado, Origen, Ranura};

controlador::modulo! {
    nombre: "ctl-almacenamiento-sdhci",
    familia: Almacenamiento,
    reglas: &[
        Regla::pci_subclase(0x08, 0x05),
        // Los que se anuncian con otra clase.
        Regla::pci(0x1180, 0x0843), Regla::pci(0x1180, 0xe822), Regla::pci(0x1180, 0xe823),
        Regla::pci(0x197b, 0x2382), Regla::pci(0x197b, 0x2392),
        Regla::acpi("80865ACA"), Regla::acpi("80865ACC"), Regla::acpi("80865AD0"),
        Regla::acpi("80860F14"), Regla::acpi("80860F16"), Regla::acpi("INT33BB"),
        Regla::acpi("INT33C6"), Regla::acpi("INT3436"), Regla::acpi("INT344D"),
        Regla::acpi("PNP0D40"), Regla::acpi("PNP0FFF"), Regla::acpi("QCOM8051"),
        Regla::acpi("QCOM8052"), Regla::acpi("AMDI0040"), Regla::acpi("AMDI0041"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, identidad, avisos, diario, .. } = contexto;
    match aparato {
        AparatoModulo::Pci(a) => {
            let (fabricante, modelo) = (identidad.valores[0] as u16, identidad.valores[1] as u16);
            desde_pci(nombre, a, fabricante, modelo, identidad.revision as u8, avisos, diario)
        }
        AparatoModulo::Acpi(a) => desde_acpi(nombre, a, avisos, diario),
        otro => Err(Fallo::nuevo(Causa::Argumento, format!("un SDHCI no está en el bus {}", otro.bus()))),
    }
}

fn desde_pci(
    nombre: String,
    aparato: Aparato,
    fabricante: u16,
    modelo: u16,
    revision: u8,
    avisos: Avisos,
    mut diario: Diario,
) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let (chip, rarezas) = chips::identificar(fabricante, modelo, revision);
    let config = Configuracion::de(&aparato);
    // Las JMicron muestran la misma ranura como función SD y como función MMC:
    // se toma la MMC.
    if chip == Chip::Jmicron && matches!(modelo, 0x2381 | 0x2391) && config.leer8(0x0E)? & 0x80 != 0 {
        return Err(Fallo::no_soportado("la función SD de una JMicron que también tiene la función MMC"));
    }
    let info = config.leer8(0x40)?;
    let cuantas = u32::from((info >> 4) & 7) + 1;
    let primera = u32::from(info & 7);
    if primera + cuantas > 6 {
        return Err(Fallo::protocolo(format!("información de ranuras imposible: {:#04x}", info)));
    }
    let mut ventanas = Vec::new();
    for i in 0..cuantas {
        ventanas.push(Registros::bar(&aparato, primera + i, registros::VENTANA)?);
    }
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
    let bits = ventanas.iter().map(|r| Ranura::bits_dma(r, rarezas)).min().unwrap_or(32);
    let dma = Dma::nuevo(&aparato, bits)?;
    let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
    let aviso = Aviso::from(vectores.modo());
    let origen = Origen::Pci(Arc::new(vectores));
    let pci = Arc::new(aparato);

    let mut ranuras: Vec<Box<dyn Anfitrion>> = Vec::new();
    let mut ultimo = None;
    for (i, registros) in ventanas.into_iter().enumerate() {
        let armado = Armado {
            nombre: format!("SDHCI {:04x}:{:04x} ranura {}", fabricante, modelo, i),
            registros,
            chip,
            rarezas,
            aparato_pci: modelo,
            pci: Some(pci.clone()),
            acpi: None,
            origen: origen.clone(),
            dma: Some(dma.clone()),
        };
        match Ranura::nueva(armado) {
            Ok(r) => ranuras.push(Box::new(r)),
            Err(f) => {
                diario.avisar(format!("ranura {}: {}", i, f));
                ultimo = Some(f);
            }
        }
    }
    if ranuras.is_empty()
        && let Some(f) = ultimo
    {
        return Err(f);
    }
    Ok(Box::new(Tarjetas::nuevo(nombre, ranuras, aviso, diario)?))
}

/// Qué es cada identificador de ACPI.
fn segun_acpi(hid: &str, uid: &str) -> (Chip, u32, u16) {
    use rareza::*;
    let intel = Chip::Intel { cola: false };
    let base = ALIMENTACION_INTEL;
    let emmc = base | EMMC | HS400_EN_CAPS;
    let sdio = base | SOLO_SDIO;
    match (hid, uid) {
        ("80865ACA", _) => (intel, base, 0x5aca),
        ("80865ACC", _) => (intel, emmc, 0),
        ("80865AD0", _) => (intel, sdio, 0),
        ("80860F14", "1") => (intel, emmc, 0),
        ("80860F14", "2") => (intel, sdio, 0),
        ("80860F14", _) => (intel, base, 0),
        ("80860F16", _) => (intel, base, 0x0f16),
        ("INT33BB", "2") => (intel, sdio, 0),
        ("INT33BB", _) => (intel, base, 0),
        ("INT33C6" | "INT3436" | "INT344D", _) => (intel, sdio, 0),
        ("AMDI0040" | "AMDI0041", _) => (Chip::AmdEmmc, EMMC | DMA32, 0),
        ("QCOM8051" | "QCOM8052", _) => (Chip::Generico, EMMC, 0),
        _ => (Chip::Generico, 0, 0),
    }
}

fn desde_acpi(
    nombre: String,
    acpi: Box<dyn AparatoAcpi>,
    avisos: Avisos,
    mut diario: Diario,
) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let hid = acpi.hid();
    let uid = acpi.uid();
    let (chip, rarezas, aparato_pci) = segun_acpi(&hid, &uid);
    let _ = acpi.fijar_energia(0);
    let registros = acpi.registros(0)?;
    let interrupcion = acpi.interrupcion(0)?;
    avisos.vincular(0, &interrupcion)?;
    // Sin dominio se mueve por el registro de datos.
    let dma = acpi
        .dma(Ranura::bits_dma(&registros, rarezas))
        .inspect_err(|f| diario.avisar(format!("sin DMA, los datos van por el registro: {}", f)))
        .ok();
    let armado = Armado {
        nombre: format!("SDHCI ACPI {} {}", hid, uid),
        registros,
        chip,
        rarezas,
        aparato_pci,
        pci: None,
        acpi: Some(acpi),
        origen: Origen::Acpi(Arc::new(interrupcion)),
        dma,
    };
    let ranura: Box<dyn Anfitrion> = Box::new(Ranura::nueva(armado)?);
    Ok(Box::new(Tarjetas::nuevo(nombre, alloc::vec![ranura], Aviso::Linea, diario)?))
}
