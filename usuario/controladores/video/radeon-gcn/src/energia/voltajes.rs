//! Los rieles de voltaje de Southern y Sea Islands con tarjeta: cómo se
//! controla cada uno (`VoltageObjectInfo`) y con qué arranca la placa
//! (`FirmwareInfo`).

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

use super::vi::bios::{Lector, objeto, voltaje_creible};

const FIRMWARE_INFO: usize = 4;
const VOLTAGE_OBJECT_INFO: usize = 32;
const POR_GPIO: u8 = 0;
const POR_SVI2: u8 = 7;
pub const VDDC: u8 = 1;
pub const MVDD: u8 = 2;
pub const VDDCI: u8 = 4;

/// Un voltaje que se pone por patas: milivoltios y el estado de las patas.
#[derive(Clone, Copy, Debug)]
pub struct Patron {
    pub mv: u16,
    pub bits: u32,
}

pub enum Riel {
    /// El voltaje queda como lo puso el arranque.
    Fijo,
    Gpio(Vec<Patron>),
    Svi2,
}

pub fn riel(atom: &Atom, tipo: u8) -> Result<Riel, Fallo> {
    let (l, largo) = Lector::de(atom, VOLTAGE_OBJECT_INFO, "VoltageObjectInfo")?;
    let t = atom.tabla_datos(VOLTAGE_OBJECT_INFO).map_err(|e| Fallo::protocolo(e.texto))?;
    if t.formato != 3 {
        return Err(Fallo::no_soportado(&format!("VoltageObjectInfo en el formato {}.{}", t.formato, t.contenido)));
    }
    if let Some(en) = objeto(&l, largo, tipo, POR_GPIO)? {
        let i = Imagen(t.bytes);
        let corta = |e: atom::Falla| Fallo::protocolo(e.texto);
        let n = usize::from(i.u8(en + 5).map_err(corta)?);
        if n == 0 || n > 32 {
            return Err(Fallo::protocolo(format!("VoltageObjectInfo: {n} voltajes por patas")));
        }
        let mut patrones = Vec::with_capacity(n);
        for k in 0..n {
            let r = en + 12 + k * 6;
            let mv = i.u16(r + 4).map_err(corta)?;
            // La memoria es un riel más alto que el del motor.
            if !(500..=1700).contains(&mv) {
                return Err(Fallo::protocolo(format!("VoltageObjectInfo: {mv} mV")));
            }
            patrones.push(Patron { mv, bits: i.u32(r).map_err(corta)? });
        }
        return Ok(Riel::Gpio(patrones));
    }
    Ok(if objeto(&l, largo, tipo, POR_SVI2)?.is_some() { Riel::Svi2 } else { Riel::Fijo })
}

/// Los bits de las patas que mueven un riel por patas.
pub fn mascara(atom: &Atom, tipo: u8) -> Result<u32, Fallo> {
    let (l, largo) = Lector::de(atom, VOLTAGE_OBJECT_INFO, "VoltageObjectInfo")?;
    let en = objeto(&l, largo, tipo, POR_GPIO)?.ok_or_else(|| Fallo::protocolo("un riel sin su objeto"))?;
    l.u32(en + 8)
}

/// Las patas de la gráfica (SVD y SVC) que hablan con el regulador SVI2.
pub fn patas_de_svi2(atom: &Atom, tipo: u8) -> Result<(u8, u8), Fallo> {
    let (l, largo) = Lector::de(atom, VOLTAGE_OBJECT_INFO, "VoltageObjectInfo")?;
    let en = objeto(&l, largo, tipo, POR_SVI2)?.ok_or_else(|| Fallo::protocolo("un riel sin su objeto"))?;
    let (svd, svc) = (l.u8(en + 6)?, l.u8(en + 7)?);
    if svd > 31 || svc > 31 {
        return Err(Fallo::protocolo(format!("VoltageObjectInfo: patas {svd} y {svc}")));
    }
    Ok((svd, svc))
}

#[derive(Clone, Copy, Debug)]
pub struct Arranque {
    pub motor_khz10: u32,
    pub memoria_khz10: u32,
    pub vddc: u16,
    pub vddci: u16,
    pub mvdd: u16,
    /// El reloj de referencia del motor, en decenas de kHz.
    pub referencia_khz10: u32,
}

pub fn arranque(atom: &Atom) -> Result<Arranque, Fallo> {
    let (l, _) = Lector::de(atom, FIRMWARE_INFO, "FirmwareInfo")?;
    let a = Arranque {
        motor_khz10: l.u32(8)?,
        memoria_khz10: l.u32(12)?,
        vddc: voltaje_creible(l.u16(46)?, "el voltaje de arranque")?,
        vddci: l.u16(78)?,
        mvdd: l.u16(92)?,
        referencia_khz10: u32::from(l.u16(82)?),
    };
    if !(1_000..=20_000).contains(&a.referencia_khz10) {
        return Err(Fallo::protocolo(format!("FirmwareInfo: reloj de referencia {}", a.referencia_khz10)));
    }
    if !(10_000..=300_000).contains(&a.motor_khz10) || !(10_000..=300_000).contains(&a.memoria_khz10) {
        return Err(Fallo::protocolo(format!(
            "FirmwareInfo: relojes de arranque {} y {}",
            a.motor_khz10, a.memoria_khz10
        )));
    }
    Ok(a)
}
