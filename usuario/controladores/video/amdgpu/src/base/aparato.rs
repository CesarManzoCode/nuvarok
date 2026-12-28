//! El aparato: su configuración PCI, sus BAR, su dominio de DMA y su
//! interrupción.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use nv::interfaz::{Cache, ModoInterrupcion};
use nv::{Aparato, DominioDma, Puerto};

use super::{Con, Mapa};
use crate::interfaz::{Falla, R};

/// Fabricante de la gráfica.
pub const AMD: u16 = 0x1002;
/// La integrada de los Ryzen 5000G.
pub const CEZANNE: u16 = 0x1638;

/// BAR de la memoria de video visible, de las campanas y de los registros.
const BAR_VIDEO: u32 = 0;
const BAR_CAMPANAS: u32 = 2;
const BAR_REGISTROS: u32 = 5;

/// Lo más que se mapea del BAR 0 fuera de Cezanne: una tarjeta puede mostrar
/// ahí decenas de GiB y la pantalla y los búferes caben de sobra en esto.
const TOPE_VIDEO: u64 = 1 << 30;

/// Configuración PCI.
const CONFIG_ID: u32 = 0x00;
const CONFIG_REVISION: u32 = 0x08;
const CONFIG_SUBSISTEMA: u32 = 0x2c;

#[derive(Clone, Copy)]
pub struct Identidad {
    pub fabricante: u16,
    pub aparato: u16,
    pub revision: u8,
    pub subsistema: u32,
}

/// El aparato tomado y sus BAR mapeados.
pub struct Abierto {
    pub aparato: Aparato,
    pub identidad: Identidad,
    pub bar0: Mapa,
    pub registros: Mapa,
    pub campanas: Mapa,
}

fn bar(aparato: &Aparato, numero: u32, cache: Option<Cache>, tope: u64) -> R<Mapa> {
    let (memoria, tamano) = aparato.bar(numero).con(&format!("AparatoBar({})", numero))?;
    let memoria = memoria.ok_or_else(|| Falla::nueva(format!("el BAR {} es de puertos de E/S, no de memoria", numero)))?;
    if let Some(c) = cache {
        // Los registros y las campanas no admiten combinar escrituras.
        memoria.cache(c).con(&format!("MemoriaCache(BAR {})", numero))?;
    }
    Mapa::nuevo(memoria, tamano.min(tope) as usize, true, &format!("EspacioMapear(BAR {})", numero))
}

/// El identificador PCI, sin tomar el aparato.
pub fn identificador(aparato: &Aparato) -> R<u16> {
    Ok((aparato.config_leer(CONFIG_ID, 4).con("AparatoConfigLeer(identificador)")? as u32 >> 16) as u16)
}

/// Comprueba que es una gráfica AMD y mapea sus BAR. No la toca todavía.
pub fn abrir(aparato: Aparato) -> R<Abierto> {
    let id = aparato.config_leer(CONFIG_ID, 4).con("AparatoConfigLeer(identificador)")? as u32;
    let revision = aparato.config_leer(CONFIG_REVISION, 1).con("AparatoConfigLeer(revisión)")? as u8;
    let subsistema = aparato.config_leer(CONFIG_SUBSISTEMA, 4).con("AparatoConfigLeer(subsistema)")? as u32;
    let identidad =
        Identidad { fabricante: id as u16, aparato: (id >> 16) as u16, revision, subsistema };
    if identidad.fabricante != AMD {
        return Err(Falla::nueva(format!("{:04x}:{:04x} no es una gráfica AMD", identidad.fabricante, identidad.aparato)));
    }
    let registros = bar(&aparato, BAR_REGISTROS, Some(Cache::SinCache), u64::MAX)?;
    let campanas = bar(&aparato, BAR_CAMPANAS, Some(Cache::SinCache), u64::MAX)?;
    let tope = if super::chips::como_cezanne(identidad.aparato) { u64::MAX } else { TOPE_VIDEO };
    let bar0 = bar(&aparato, BAR_VIDEO, None, tope)?;
    Ok(Abierto { aparato, identidad, bar0, registros, campanas })
}

/// El dominio de DMA y el bus maestro (lo que necesita la gráfica para leer la
/// memoria del sistema y avisar por interrupción).
pub fn habilitar_dma(aparato: &Aparato) -> R<DominioDma> {
    let dominio = aparato.dominio_dma().con("AparatoDominioDma")?;
    aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
    Ok(dominio)
}

/// La interrupción MSI del aparato, vinculada al puerto del servicio.
pub fn interrupcion(aparato: &Aparato, puerto: &Puerto, clave: u64) -> R<nv::manija::Interrupcion> {
    let irq = aparato.interrupcion(ModoInterrupcion::Msi, 0).con("AparatoInterrupcion(MSI)")?;
    irq.vincular(puerto, clave).con("InterrupcionVincular")?;
    Ok(irq)
}

pub fn describir(i: &Identidad) -> String {
    format!("{:04x}:{:04x} revisión {:#04x}, subsistema {:08x}", i.fabricante, i.aparato, i.revision, i.subsistema)
}
