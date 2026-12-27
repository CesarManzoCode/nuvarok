//! Lectura de la tabla IVRS (AMD I/O Virtualization Reporting Structure).
//!
//! La IVRS describe cada IOMMU (bloques IVHD), qué DeviceID traduce cada una
//! con qué ajustes de interrupciones, los alias (pedidos que llegan con el
//! DeviceID de otro), los aparatos especiales (IOAPIC y HPET, que no se ven
//! en PCI) y las zonas de memoria que el firmware necesita que ciertos
//! aparatos sigan alcanzando (bloques IVMD).
//!
//! De una misma IOMMU puede haber bloques de tipo 10h, 11h y 40h: se usa el de
//! tipo más alto que se conoce, que es el más completo.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use comun::llamadas::Error;

/// Banderas de `ajustes` de una entrada de aparato (las de la DTE).
pub mod ajuste {
    pub const INIT_PASA: u8 = 1 << 0;
    pub const EXTINT_PASA: u8 = 1 << 1;
    pub const NMI_PASA: u8 = 1 << 2;
    /// Bits 5:4: manejo de mensajes de administración del sistema.
    pub const SYSMGT_DESPLAZAMIENTO: u8 = 4;
    pub const LINT0_PASA: u8 = 1 << 6;
    pub const LINT1_PASA: u8 = 1 << 7;
}

/// Banderas de un IVHD (bits que pasan al registro de control).
pub mod bandera_ivhd {
    pub const HT_TUNEL: u8 = 1 << 0;
    pub const PASS_PW: u8 = 1 << 1;
    pub const RES_PASS_PW: u8 = 1 << 2;
    pub const ISOC: u8 = 1 << 3;
    pub const COHERENTE: u8 = 1 << 5;
}

/// Banderas de un IVMD.
pub mod bandera_ivmd {
    pub const UNIDAD: u8 = 1 << 0;
    pub const LEER: u8 = 1 << 1;
    pub const ESCRIBIR: u8 = 1 << 2;
    pub const EXCLUSION: u8 = 1 << 3;
}

/// Un rango de DeviceID con sus ajustes y, si corresponde, su alias.
#[derive(Clone, Copy, Debug)]
pub struct RangoAparatos {
    pub desde: u16,
    pub hasta: u16,
    pub ajustes: u8,
    /// DeviceID con el que la IOMMU ve los pedidos de todo el rango.
    pub alias: Option<u16>,
}

/// IOAPIC o HPET con su DeviceID.
#[derive(Clone, Copy, Debug)]
pub struct Especial {
    /// 1 = IOAPIC, 2 = HPET.
    pub variedad: u8,
    /// ID del IOAPIC (el de la MADT) o número del HPET.
    pub manija: u8,
    pub id_aparato: u16,
    pub ajustes: u8,
}

pub const ESPECIAL_IOAPIC: u8 = 1;
pub const ESPECIAL_HPET: u8 = 2;

/// Aparato que solo existe en ACPI, con el DeviceID de sus pedidos.
#[derive(Clone, Debug)]
pub struct NombreAcpi {
    pub hid: String,
    /// `_UID` como texto (un entero, en decimal). `None`: vale cualquiera.
    pub uid: Option<String>,
    pub id_aparato: u16,
}

/// Un bloque IVHD: una IOMMU.
#[derive(Debug)]
pub struct Ivhd {
    pub tipo: u8,
    pub banderas: u8,
    /// DeviceID de la propia IOMMU (su función PCI).
    pub id_aparato: u16,
    /// Desplazamiento de su capacidad en la configuración PCI.
    pub capacidad: u16,
    /// Dirección física de sus registros.
    pub base: u64,
    pub segmento: u16,
    /// Copia del EFR (tipos 11h y 40h; 0 en 10h).
    pub efr: u64,
    pub rangos: Vec<RangoAparatos>,
    pub especiales: Vec<Especial>,
    pub nombres: Vec<NombreAcpi>,
}

/// Un bloque IVMD: memoria que ciertos aparatos deben poder seguir usando.
#[derive(Clone, Copy, Debug)]
pub struct Ivmd {
    pub banderas: u8,
    /// Aparatos a los que aplica (inclusivo); `None` = todos.
    pub aparatos: Option<(u16, u16)>,
    pub inicio: u64,
    pub largo: u64,
}

/// La IVRS interpretada.
#[derive(Debug)]
pub struct Ivrs {
    pub info: u32,
    pub unidades: Vec<Ivhd>,
    pub memorias: Vec<Ivmd>,
}

fn u16_en(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_en(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn u64_en(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// Interpreta la IVRS. `FormatoInvalido` si su estructura no cierra; los
/// bloques de tipo desconocido se saltan.
pub fn leer(tabla: &[u8]) -> Result<Ivrs, Error> {
    let info = u32_en(tabla, 36).ok_or(Error::FormatoInvalido)?;
    let mut unidades: Vec<Ivhd> = Vec::new();
    let mut memorias = Vec::new();
    let mut i = 48;
    while i + 4 <= tabla.len() {
        let tipo = tabla[i];
        let largo = usize::from(u16_en(tabla, i + 2).ok_or(Error::FormatoInvalido)?);
        if largo < 4 || i + largo > tabla.len() {
            crate::error!("iommu: bloque {:#04x} de la IVRS con largo {} en {} no cabe en la tabla", tipo, largo, i);
            return Err(Error::FormatoInvalido);
        }
        let bloque = &tabla[i..i + largo];
        match tipo {
            0x10 | 0x11 | 0x40 => {
                let ivhd = leer_ivhd(bloque)?;
                match unidades.iter_mut().find(|u| u.segmento == ivhd.segmento && u.id_aparato == ivhd.id_aparato) {
                    Some(u) if u.tipo >= ivhd.tipo => {}
                    Some(u) => *u = ivhd,
                    None => {
                        unidades.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                        unidades.push(ivhd);
                    }
                }
            }
            0x20..=0x22 => {
                memorias.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                memorias.push(leer_ivmd(bloque)?);
            }
            _ => crate::depurar!("iommu: bloque {:#04x} de la IVRS no usado", tipo),
        }
        i += largo;
    }
    Ok(Ivrs { info, unidades, memorias })
}

fn leer_ivhd(b: &[u8]) -> Result<Ivhd, Error> {
    let tipo = b[0];
    let cabecera = if tipo == 0x10 { 24 } else { 40 };
    if b.len() < cabecera {
        return Err(Error::FormatoInvalido);
    }
    let mut ivhd = Ivhd {
        tipo,
        banderas: b[1],
        id_aparato: u16_en(b, 4).ok_or(Error::FormatoInvalido)?,
        capacidad: u16_en(b, 6).ok_or(Error::FormatoInvalido)?,
        base: u64_en(b, 8).ok_or(Error::FormatoInvalido)?,
        segmento: u16_en(b, 16).ok_or(Error::FormatoInvalido)?,
        efr: if tipo == 0x10 { 0 } else { u64_en(b, 24).ok_or(Error::FormatoInvalido)? },
        rangos: Vec::new(),
        especiales: Vec::new(),
        nombres: Vec::new(),
    };
    // Inicio de rango pendiente: (desde, ajustes, alias).
    let mut inicio: Option<(u16, u8, Option<u16>)> = None;
    let mut i = cabecera;
    while i < b.len() {
        let t = b[i];
        let largo = match t {
            0xF0 => 22 + usize::from(*b.get(i + 21).ok_or(Error::FormatoInvalido)?),
            0x00..=0x3F => 4,
            0x40..=0x7F => 8,
            0x80..=0xBF => 16,
            _ => 32,
        };
        if i + largo > b.len() {
            crate::error!("iommu: entrada {:#04x} del IVHD de {:#06x} no cabe en el bloque", t, ivhd.id_aparato);
            return Err(Error::FormatoInvalido);
        }
        let e = &b[i..i + largo];
        let id = u16_en(e, 1).unwrap_or(0);
        let ajustes = e[3];
        let mut agregar = |r: RangoAparatos| -> Result<(), Error> {
            ivhd.rangos.try_reserve(1).map_err(|_| Error::SinMemoria)?;
            ivhd.rangos.push(r);
            Ok(())
        };
        match t {
            0x01 => agregar(RangoAparatos { desde: 0, hasta: u16::MAX, ajustes, alias: None })?,
            0x02 | 0x46 => agregar(RangoAparatos { desde: id, hasta: id, ajustes, alias: None })?,
            0x03 | 0x47 => inicio = Some((id, ajustes, None)),
            0x42 => {
                let alias = u16_en(e, 5).ok_or(Error::FormatoInvalido)?;
                agregar(RangoAparatos { desde: id, hasta: id, ajustes, alias: Some(alias) })?;
            }
            0x43 => inicio = Some((id, ajustes, Some(u16_en(e, 5).ok_or(Error::FormatoInvalido)?))),
            0x04 => match inicio.take() {
                Some((desde, ajustes, alias)) if desde <= id => {
                    agregar(RangoAparatos { desde, hasta: id, ajustes, alias })?
                }
                _ => crate::aviso!(
                    "iommu: fin de rango {:#06x} sin inicio válido en el IVHD de {:#06x}; se ignora",
                    id,
                    ivhd.id_aparato
                ),
            },
            0x48 => {
                ivhd.especiales.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                ivhd.especiales.push(Especial {
                    variedad: e[7],
                    manija: e[4],
                    id_aparato: u16_en(e, 5).ok_or(Error::FormatoInvalido)?,
                    ajustes,
                });
            }
            0xF0 => {
                agregar(RangoAparatos { desde: id, hasta: id, ajustes, alias: None })?;
                match nombre_acpi(e, id) {
                    Some(n) => {
                        ivhd.nombres.try_reserve(1).map_err(|_| Error::SinMemoria)?;
                        ivhd.nombres.push(n);
                    }
                    None => crate::aviso!("iommu: el aparato ACPI {:#06x} de la IVRS no trae un nombre válido", id),
                }
            }
            _ => {}
        }
        i += largo;
    }
    Ok(ivhd)
}

/// El nombre de una entrada 0xF0: `_HID` en 4..12, `_CID` en 12..20, formato
/// del `_UID` en 20 (0 no hay, 1 entero, 2 texto), su largo en 21 y él en 22.
fn nombre_acpi(e: &[u8], id_aparato: u16) -> Option<NombreAcpi> {
    let texto = |b: &[u8]| {
        let fin = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        core::str::from_utf8(b.get(..fin)?).ok().map(|t| t.trim().to_string())
    };
    let hid = texto(e.get(4..12)?)?;
    if hid.is_empty() {
        return None;
    }
    let uid = e.get(22..)?;
    let uid = match *e.get(20)? {
        0 => None,
        1 => Some(uid.iter().take(8).rev().fold(0u64, |n, &b| (n << 8) | u64::from(b)).to_string()),
        2 => Some(texto(uid)?),
        _ => return None,
    };
    Some(NombreAcpi { hid, uid, id_aparato })
}

fn leer_ivmd(b: &[u8]) -> Result<Ivmd, Error> {
    if b.len() < 32 {
        return Err(Error::FormatoInvalido);
    }
    let id = u16_en(b, 4).ok_or(Error::FormatoInvalido)?;
    let auxiliar = u16_en(b, 6).ok_or(Error::FormatoInvalido)?;
    let aparatos = match b[0] {
        0x20 => None,
        0x21 => Some((id, id)),
        _ => Some((id.min(auxiliar), id.max(auxiliar))),
    };
    Ok(Ivmd {
        banderas: b[1],
        aparatos,
        inicio: u64_en(b, 16).ok_or(Error::FormatoInvalido)?,
        largo: u64_en(b, 24).ok_or(Error::FormatoInvalido)?,
    })
}
