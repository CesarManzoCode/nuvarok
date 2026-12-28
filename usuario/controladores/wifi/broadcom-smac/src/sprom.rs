//! La SPROM de la placa: la dirección, el país, la potencia y los coeficientes
//! del amplificador con que se calibra la radio. En el plano de fondo antiguo se
//! lee del BAR 0, fuera de la ventana (revisiones 1 a 5 y 8 a 9); en el bus AI,
//! por ChipCommon o de la memoria OTP (revisiones 8 a 11).

use alloc::format;
use alloc::vec::Vec;

use broadcom_bus::Chip;
use controlador::Fallo;

use crate::placa::{SPROM_EN_BAR, Tarjeta};

/// Palabras de las revisiones 1 a 3 y de las 4 y 5.
const CORTA: usize = 64;
const LARGA: usize = 220;

/// Banderas de la placa que cambian cómo se maneja.
pub mod placa_con {
    pub const BLUETOOTH: u16 = 0x0001;
    /// Una patilla gobierna el amplificador.
    pub const AMPLIFICADOR: u16 = 0x0002;
    pub const RSSI: u16 = 0x0008;
    pub const SIN_RELOJ_LENTO: u16 = 0x0020;
    pub const MODULO_FRONTAL: u16 = 0x0800;
    pub const LNA_EXTERNO: u16 = 0x1000;
    pub const BLUETOOTH_ALTERNO: u16 = 0x4000;
    pub const IQ_ALTERNA: u16 = 0x8000;
}

pub struct Sprom {
    pub revision: u8,
    pub revision_de_placa: u16,
    pub mac: [u8; 6],
    /// El código de país de las revisiones 1 a 3 (5: Japón) o 0.
    pub pais: u8,
    /// Antenas de 2,4 GHz (máscara).
    pub antenas: u8,
    pub banderas: u16,
    /// Coeficientes de la curva del amplificador.
    pub pa: [i16; 3],
    pub tssi_reposo: i8,
    /// Potencia máxima en cuartos de dBm.
    pub potencia_maxima: u8,
    /// Las banderas 17 a 32 y las segundas banderas (desde la revisión 4).
    pub banderas_altas: u16,
    pub banderas2: u16,
    palabras: Vec<u16>,
}

impl Sprom {
    /// La palabra en el desplazamiento en bytes `d`; sin grabar se lee 0.
    pub fn palabra(&self, d: usize) -> u16 {
        match self.palabras.get(d / 2) {
            Some(&0xFFFF) | None => 0,
            Some(&p) => p,
        }
    }

    /// La palabra tal cual, sin distinguir la que no está grabada.
    pub fn palabra_cruda(&self, d: usize) -> u16 {
        self.palabras.get(d / 2).copied().unwrap_or(0xFFFF)
    }
}

/// La de una tarjeta de bus AI.
pub fn del_chip(t: &Tarjeta, chip: &Chip) -> Result<Sprom, Fallo> {
    let leida = broadcom_bus::sprom::Sprom::leer(t, chip);
    t.volver()?;
    let leida = leida?;
    let palabras: Vec<u16> = (0..234).map(|i| leida.palabra(2 * i)).collect();
    let mut s = extraer(&palabras, leida.revision.min(9))?;
    s.revision = leida.revision;
    Ok(s)
}

/// Lee la SPROM entera y la comprueba contra su suma.
pub fn leer(t: &Tarjeta) -> Result<Sprom, Fallo> {
    let mut palabras: Vec<u16> = Vec::with_capacity(LARGA);
    for tamano in [CORTA, LARGA] {
        while palabras.len() < tamano {
            palabras.push(t.regs.leer16(SPROM_EN_BAR + palabras.len() * 2));
        }
        if palabras.iter().all(|&p| p == 0xFFFF) || palabras.iter().all(|&p| p == 0) {
            return Err(Fallo::ausente("la tarjeta no tiene grabada su SPROM"));
        }
        let ultima = palabras.last().copied().unwrap_or(0);
        if crc(&palabras) != (ultima >> 8) as u8 {
            continue;
        }
        return extraer(&palabras, ultima as u8);
    }
    Err(Fallo::protocolo("la SPROM no cuadra con su suma en ninguno de sus dos tamaños"))
}

fn extraer(p: &[u16], revision: u8) -> Result<Sprom, Fallo> {
    let w = |d: usize| p.get(d / 2).copied().unwrap_or(0);
    let mac = |d: usize| {
        let mut m = [0u8; 6];
        for (i, x) in m.chunks_mut(2).enumerate() {
            x.copy_from_slice(&w(d + 2 * i).to_be_bytes()[..x.len()]);
        }
        m
    };
    // Sin grabar, todo en unos: como si no dijera nada.
    let palabra = |d: usize| if w(d) == 0xFFFF { 0 } else { w(d) };
    let s = match revision {
        1..=3 => {
            let placa = w(0x5C);
            Sprom {
                revision,
                revision_de_placa: placa & 0x00FF,
                // La revisión 3 corre su dirección dos bytes.
                mac: mac(if revision == 3 { 0x4A } else { 0x48 }),
                pais: ((placa & 0x0F00) >> 8) as u8,
                antenas: ((placa & 0x3000) >> 12) as u8,
                banderas: palabra(0x72),
                pa: [palabra(0x5E) as i16, palabra(0x60) as i16, palabra(0x62) as i16],
                tssi_reposo: (w(0x70) & 0x00FF) as u8 as i8,
                potencia_maxima: (w(0x68) & 0x00FF) as u8,
                banderas_altas: 0,
                banderas2: 0,
                palabras: p.to_vec(),
            }
        }
        4 | 5 => {
            if p.len() < LARGA {
                return Err(Fallo::protocolo(format!("una SPROM de revisión {revision} de {} palabras", p.len())));
            }
            let (direccion, banderas) = if revision == 4 { (0x4C, 0x44) } else { (0x52, 0x4A) };
            Sprom {
                revision,
                revision_de_placa: w(0x42),
                mac: mac(direccion),
                pais: 0,
                antenas: (w(0x5C) & 0x00FF) as u8,
                banderas: palabra(banderas),
                pa: [0; 3],
                tssi_reposo: (w(0x80) >> 8) as u8 as i8,
                potencia_maxima: (w(0x80) & 0x00FF) as u8,
                banderas_altas: palabra(banderas + 2),
                banderas2: palabra(if revision == 4 { 0x48 } else { 0x4E }),
                palabras: p.to_vec(),
            }
        }
        8..=9 => {
            if p.len() < LARGA {
                return Err(Fallo::protocolo(format!("una SPROM de revisión {revision} de {} palabras", p.len())));
            }
            Sprom {
                revision,
                revision_de_placa: w(0x82),
                mac: mac(0x8C),
                pais: 0,
                antenas: (w(0x9C) & 0x00FF) as u8,
                banderas: palabra(0x84),
                pa: [palabra(0xC2) as i16, palabra(0xC4) as i16, palabra(0xC6) as i16],
                tssi_reposo: (w(0xC0) >> 8) as u8 as i8,
                potencia_maxima: (w(0xC0) & 0x00FF) as u8,
                banderas_altas: palabra(0x86),
                banderas2: palabra(0x88),
                palabras: p.to_vec(),
            }
        }
        _ => return Err(Fallo::no_soportado(&format!("SPROM de revisión {revision}: se leen de la 1 a la 5 y 8 o 9"))),
    };
    if s.mac == [0; 6] || s.mac[0] & 1 != 0 {
        return Err(Fallo::protocolo("la SPROM no trae una dirección válida"));
    }
    Ok(s)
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
