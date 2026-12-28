//! La SPROM de las tarjetas con la radio gobernada por el equipo (o su copia en
//! la memoria OTP del chip), leída por ChipCommon: de ahí salen la dirección de
//! la tarjeta, el país y la revisión de la placa. Revisiones 8 a 11.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::{COMUN, Chip, Placa, comun};

const HAY_SPROM: u32 = 1 << 30;
const HAY_OTP_BYTES: u32 = 0x0038_0000;
const DISPOSICION_OTP: u32 = 0x01C;
const OTP_GRABADA: u32 = 0x100;

/// Palabras de cada formato, de menor a mayor.
const TAMANOS: [usize; 3] = [220, 230, 234];

/// Lo que se usa de la SPROM.
pub struct Sprom {
    pub revision: u8,
    pub revision_de_placa: u16,
    pub mac: [u8; 6],
    pub pais: [u8; 2],
    palabras: Vec<u16>,
}

impl Sprom {
    /// La palabra en el desplazamiento en bytes `d`.
    pub fn palabra(&self, d: usize) -> u16 {
        self.palabras.get(d / 2).copied().unwrap_or(0)
    }

    pub fn leer(placa: &dyn Placa, chip: &Chip) -> Result<Sprom, Fallo> {
        // En la BCM4331 la SPROM comparte patillas con el amplificador de
        // fuera: se sueltan mientras se lee y se dejan como estaban.
        if !matches!(chip.id, 0x4331 | 43431) {
            return Sprom::leer_tal_cual(placa, chip);
        }
        let antes = placa.leer32(COMUN + comun::CHIPCONTROL_DIR)?;
        let sin = antes & !(AMPLIFICADOR_4331 | AMPLIFICADOR_4331_SEGUNDO | AMPLIFICADOR_4331_EN_PATILLAS);
        placa.escribir32(COMUN + comun::CHIPCONTROL_DIR, sin)?;
        let leida = Sprom::leer_tal_cual(placa, chip);
        placa.escribir32(COMUN + comun::CHIPCONTROL_DIR, antes)?;
        leida
    }

    fn leer_tal_cual(placa: &dyn Placa, chip: &Chip) -> Result<Sprom, Fallo> {
        let inicio = donde(placa, chip)?;
        let mut palabras: Vec<u16> = Vec::new();
        for &tamano in &TAMANOS {
            while palabras.len() < tamano {
                let d = inicio.wrapping_add((palabras.len() as u32).wrapping_mul(2));
                let doble = placa.leer32(COMUN + (d & !3))?;
                palabras.push((doble >> ((d & 2) * 8)) as u16);
            }
            let ultima = palabras.last().copied().unwrap_or(0);
            if crc(&palabras) != (ultima >> 8) as u8 {
                continue;
            }
            let revision = ultima as u8;
            if !(8..=11).contains(&revision) {
                return Err(Fallo::no_soportado(&format!("SPROM de revisión {revision}: solo se leen de la 8 a la 11")));
            }
            let mut sprom =
                Sprom { revision, revision_de_placa: 0, mac: [0; 6], pais: [0; 2], palabras: core::mem::take(&mut palabras) };
            sprom.revision_de_placa = sprom.palabra(0x82);
            for i in 0..3 {
                let [alta, baja] = sprom.palabra(0x8C + 2 * i).to_be_bytes();
                if let Some(par) = sprom.mac.get_mut(2 * i..2 * i + 2) {
                    par.copy_from_slice(&[alta, baja]);
                }
            }
            sprom.pais = sprom.palabra(0x92).to_be_bytes();
            return Ok(sprom);
        }
        Err(Fallo::protocolo(format!("la SPROM de {} no cuadra con su suma en ningún tamaño", chip.nombre())))
    }
}

/// Las líneas del amplificador de fuera de la BCM4331, en el control del chip
/// de ChipCommon.
pub const AMPLIFICADOR_4331: u32 = 1 << 4;
pub const AMPLIFICADOR_4331_SEGUNDO: u32 = 1 << 12;
/// Las de los encapsulados 9 y 11, por otras patillas.
pub const AMPLIFICADOR_4331_EN_PATILLAS: u32 = 1 << 7;

/// Desplazamiento en ChipCommon donde se lee: la SPROM de fuera si la hay, o la
/// región de uso general de la OTP.
fn donde(placa: &dyn Placa, chip: &Chip) -> Result<u32, Fallo> {
    let cc = chip.nucleo(crate::nucleo::COMUN).ok_or_else(|| Fallo::protocolo("sin ChipCommon"))?;
    let estado = placa.leer32(COMUN + 0x2C)?;
    let de_fuera = if cc.rev >= 31 {
        chip.capacidades & HAY_SPROM != 0 && placa.leer32(COMUN + comun::SROM_CONTROL)? & 1 != 0
    } else if chip.id == 0x4313 {
        estado & 1 != 0
    } else {
        true
    };
    if de_fuera {
        return Ok(comun::SPROM);
    }
    let hay_otp = match chip.id {
        0x4313 => estado & 2 != 0,
        43224 | 43225 => true,
        43217 | 43227 | 43228 => estado & 2 != 0,
        0x4331 => estado & 4 != 0,
        _ => false,
    };
    if !hay_otp || chip.capacidades & HAY_OTP_BYTES == 0 {
        return Err(Fallo::ausente("la tarjeta no tiene SPROM ni OTP legible"));
    }
    if placa.leer32(COMUN + comun::ESTADO_OTP)? & OTP_GRABADA == 0 {
        return Err(Fallo::ausente("la OTP de la tarjeta está sin grabar"));
    }
    let region = placa.leer32(COMUN + DISPOSICION_OTP)? & 0xFFF;
    Ok(comun::SPROM + (region >> 3))
}

/// CRC-8 de Broadcom (polinomio reflejado 0xAB) sobre todo menos el byte donde
/// va la propia suma.
fn crc(palabras: &[u16]) -> u8 {
    let total = palabras.len().saturating_mul(2).saturating_sub(1);
    let mut crc = 0xFFu8;
    for byte in palabras.iter().flat_map(|p| p.to_le_bytes()).take(total) {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xAB } else { crc >> 1 };
        }
    }
    crc ^ 0xFF
}
