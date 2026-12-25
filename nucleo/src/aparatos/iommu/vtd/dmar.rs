//! Lectura de la tabla DMAR (especificación, capítulo 8).
//!
//! La DMAR describe cada unidad (DRHD) y qué aparatos traduce, la memoria del
//! firmware que ciertos aparatos usan (RMRR), los puertos raíz que dejan pasar
//! ATS (ATSR), el nodo de memoria de cada unidad (RHSA), los aparatos que solo
//! existen en ACPI (ANDD) y los integrados que exigen ATS (SATC y SIDP).
//!
//! Un alcance nombra un aparato por su camino desde un bus: en cada paso
//! menos el último hay un puente, y el bus siguiente se lee de su registro de
//! bus secundario.

use alloc::string::String;
use alloc::vec::Vec;

use comun::llamadas::Error;

use crate::aparatos::ecam;
use crate::aparatos::pci::{Direccion, reg};

/// Banderas de la cabecera.
pub const REMAPEO: u8 = 1 << 0;
pub const EVITAR_X2APIC: u8 = 1 << 1;
pub const PROTEGIDO_EN_ARRANQUE: u8 = 1 << 2;
pub const EVITAR_DMA: u8 = 1 << 3;

/// Bandera de un alcance de la SIDP: el aparato exige ATS.
const SIDP_EXIGE_ATS: u8 = 1 << 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoAlcance {
    /// Una función.
    Funcion,
    /// Un puente y todo lo que cuelga de él.
    Rama,
    IoApic,
    Hpet,
    /// Aparato que solo existe en ACPI (ver `Dmar::nombres`).
    Acpi,
}

/// Un aparato nombrado por una estructura, ya resuelto.
#[derive(Clone, Copy, Debug)]
pub struct Alcance {
    pub tipo: TipoAlcance,
    pub banderas: u8,
    /// ID del IOAPIC, número del HPET o del ANDD.
    pub numero: u8,
    pub direccion: Direccion,
}

#[derive(Debug)]
pub struct Drhd {
    pub segmento: u16,
    pub todo: bool,
    pub base: u64,
    /// Bytes de la ventana de registros.
    pub largo: u64,
    pub alcances: Vec<Alcance>,
}

#[derive(Debug)]
pub struct Rmrr {
    pub inicio: u64,
    /// Último byte.
    pub limite: u64,
    pub alcances: Vec<Alcance>,
}

#[derive(Debug)]
pub struct Atsr {
    pub segmento: u16,
    pub todos: bool,
    pub alcances: Vec<Alcance>,
}

#[derive(Debug, Default)]
pub struct Dmar {
    pub banderas: u8,
    /// Bits de dirección física que alcanza el DMA.
    pub bits_fisicos: u32,
    pub unidades: Vec<Drhd>,
    pub memorias: Vec<Rmrr>,
    pub puertos_ats: Vec<Atsr>,
    /// Base de una unidad y su nodo de memoria.
    pub nodos: Vec<(u64, u32)>,
    pub nombres: Vec<(u8, String)>,
    /// Funciones que solo funcionan con ATS.
    pub exigen_ats: Vec<Direccion>,
}

fn u16_en(b: &[u8], i: usize) -> Result<u16, Error> {
    b.get(i..i + 2).and_then(|x| x.try_into().ok()).map(u16::from_le_bytes).ok_or(Error::FormatoInvalido)
}

fn u32_en(b: &[u8], i: usize) -> Result<u32, Error> {
    b.get(i..i + 4).and_then(|x| x.try_into().ok()).map(u32::from_le_bytes).ok_or(Error::FormatoInvalido)
}

fn u64_en(b: &[u8], i: usize) -> Result<u64, Error> {
    b.get(i..i + 8).and_then(|x| x.try_into().ok()).map(u64::from_le_bytes).ok_or(Error::FormatoInvalido)
}

fn poner<T>(v: &mut Vec<T>, x: T) -> Result<(), Error> {
    v.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    v.push(x);
    Ok(())
}

/// Interpreta la DMAR. Una estructura que no cierra corta la lectura con
/// `FormatoInvalido`; las de tipo desconocido se saltan, como pide la
/// especificación.
pub fn leer(tabla: &[u8]) -> Result<Dmar, Error> {
    let mut d = Dmar {
        bits_fisicos: u32::from(*tabla.get(36).ok_or(Error::FormatoInvalido)?) + 1,
        banderas: *tabla.get(37).ok_or(Error::FormatoInvalido)?,
        ..Dmar::default()
    };
    let mut satc: Vec<Direccion> = Vec::new();
    let mut hay_sidp = false;
    let mut i = 48;
    while i + 4 <= tabla.len() {
        let tipo = u16_en(tabla, i)?;
        let largo = usize::from(u16_en(tabla, i + 2)?);
        let Some(b) = tabla.get(i..i + largo).filter(|_| largo >= 4) else {
            crate::error!("iommu: la estructura {} de la DMAR con largo {} en {} no cabe en la tabla", tipo, largo, i);
            return Err(Error::FormatoInvalido);
        };
        match tipo {
            0 => {
                let segmento = u16_en(b, 6)?;
                let unidad = Drhd {
                    segmento,
                    todo: b.get(4).is_some_and(|x| x & 1 != 0),
                    base: u64_en(b, 8)?,
                    largo: 4096 << (b.get(5).copied().unwrap_or(0) & 0xF),
                    alcances: alcances(b, 16, segmento)?,
                };
                poner(&mut d.unidades, unidad)?;
            }
            1 => {
                let r = Rmrr { inicio: u64_en(b, 8)?, limite: u64_en(b, 16)?, alcances: alcances(b, 24, u16_en(b, 6)?)? };
                if r.limite <= r.inicio {
                    crate::error!("iommu: la DMAR declara una memoria del firmware imposible ({:#x}..={:#x}); se ignora", r.inicio, r.limite);
                } else {
                    poner(&mut d.memorias, r)?;
                }
            }
            2 => {
                let segmento = u16_en(b, 6)?;
                let a = Atsr { segmento, todos: b.get(4).is_some_and(|x| x & 1 != 0), alcances: alcances(b, 8, segmento)? };
                poner(&mut d.puertos_ats, a)?;
            }
            3 => poner(&mut d.nodos, (u64_en(b, 8)?, u32_en(b, 16)?))?,
            4 => {
                let nombre: String = b.get(8..).unwrap_or(&[]).iter().take_while(|&&c| c != 0).map(|&c| char::from(c)).collect();
                poner(&mut d.nombres, (*b.get(7).ok_or(Error::FormatoInvalido)?, nombre))?;
            }
            5 if b.get(4).is_some_and(|x| x & 1 != 0) => {
                for a in alcances(b, 8, u16_en(b, 6)?)? {
                    poner(&mut satc, a.direccion)?;
                }
            }
            6 => {
                hay_sidp = true;
                for a in alcances(b, 8, u16_en(b, 6)?)? {
                    if a.banderas & SIDP_EXIGE_ATS != 0 {
                        poner(&mut d.exigen_ats, a.direccion)?;
                    }
                }
            }
            _ => crate::depurar!("iommu: estructura {} de la DMAR sin uso", tipo),
        }
        i += largo;
    }
    // Con SIDP, la SATC no cuenta.
    if !hay_sidp {
        d.exigen_ats = satc;
    }
    Ok(d)
}

fn alcances(b: &[u8], desde: usize, segmento: u16) -> Result<Vec<Alcance>, Error> {
    let mut v = Vec::new();
    let mut i = desde;
    while i < b.len() {
        let largo = usize::from(*b.get(i + 1).ok_or(Error::FormatoInvalido)?);
        let Some(e) = b.get(i..i + largo).filter(|_| largo >= 8 && largo % 2 == 0) else {
            crate::error!("iommu: alcance de la DMAR con largo {} en {}: no cabe en su estructura", largo, i);
            return Err(Error::FormatoInvalido);
        };
        i += largo;
        let tipo = match e[0] {
            1 => TipoAlcance::Funcion,
            2 => TipoAlcance::Rama,
            3 => TipoAlcance::IoApic,
            4 => TipoAlcance::Hpet,
            5 => TipoAlcance::Acpi,
            otro => {
                crate::aviso!("iommu: alcance de tipo {} en la DMAR, desconocido; se ignora", otro);
                continue;
            }
        };
        match resolver(segmento, e[5], &e[6..]) {
            Some(direccion) => poner(&mut v, Alcance { tipo, banderas: e[2], numero: e[4], direccion })?,
            None => crate::aviso!(
                "iommu: la DMAR nombra un aparato ({:?}, desde el bus {:02x}, camino {:02x?}) detrás de un puente que no está; se ignora",
                tipo,
                e[5],
                &e[6..]
            ),
        }
    }
    Ok(v)
}

/// Dirección del aparato al final del camino (pares aparato, función).
fn resolver(segmento: u16, mut bus: u8, camino: &[u8]) -> Option<Direccion> {
    let pasos = camino.len() / 2;
    for (n, paso) in camino.chunks_exact(2).enumerate() {
        if paso[0] > 31 || paso[1] > 7 {
            return None;
        }
        let d = Direccion::nueva(segmento, bus, paso[0], paso[1]);
        if n + 1 == pasos {
            return Some(d);
        }
        if ecam::leer16(d, reg::FABRICANTE) == 0xFFFF {
            return None;
        }
        bus = ecam::leer8(d, reg::BUS_SECUNDARIO);
        if bus == 0 {
            return None;
        }
    }
    None
}
