//! El panel fijo: su secuenciador de energía y su luz de fondo.

use controlador::fallo::Fallo;

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const PP_ESTADO: u32 = 0xc7200;
const PP_CONTROL: u32 = 0xc7204;
const PP_ENCENDIDO: u32 = 1 << 31;
const PP_QUERER: u32 = 1;

// Retroiluminación por PWM del PCH.
const BLC_CTL: u32 = 0xc8250;
const BLC_FRECUENCIA: u32 = 0xc8254;
const BLC_CICLO: u32 = 0xc8258;
const BLC_ENCENDIDA: u32 = 1 << 31;

/// Enciende la energía del panel con las pausas que dejó puestas el firmware.
pub fn encender(m: &Mmio) -> Result<(), Fallo> {
    if m.leer(PP_ESTADO) & PP_ENCENDIDO != 0 {
        return Ok(());
    }
    m.cambiar(PP_CONTROL, 0, PP_QUERER);
    m.esperar("el panel no encendió", PP_ESTADO, PP_ENCENDIDO, PP_ENCENDIDO, 5_000_000).map(|_| ())
}

/// El PCH de Skylake y Kaby Lake guarda frecuencia y ciclo en un solo
/// registro; los posteriores, en dos.
fn junto(m: &Mmio, chip: &Chip) -> bool {
    matches!(chip.familia, Familia::Skylake | Familia::KabyLake)
        || (chip.familia == Familia::CoffeeLake && m.leer(BLC_CICLO) == 0 && m.leer(BLC_FRECUENCIA) >> 16 != 0)
}

/// (ciclo, período) del PWM, si está configurado.
fn pwm(m: &Mmio, chip: &Chip) -> Option<(u32, u32)> {
    let (ciclo, periodo) = if junto(m, chip) {
        let v = m.leer(BLC_FRECUENCIA);
        (v & 0xffff, v >> 16)
    } else {
        (m.leer(BLC_CICLO), m.leer(BLC_FRECUENCIA))
    };
    (periodo != 0).then_some((ciclo, periodo))
}

/// El brillo de 0 a 65535, o `None` si el firmware no dejó el PWM configurado.
pub fn brillo(m: &Mmio, chip: &Chip) -> Option<u16> {
    let (ciclo, periodo) = pwm(m, chip)?;
    Some((u64::from(ciclo.min(periodo)) * 65_535 / u64::from(periodo)) as u16)
}

pub fn fijar_brillo(m: &Mmio, chip: &Chip, brillo: u16) -> Result<(), Fallo> {
    let (_, periodo) = pwm(m, chip).ok_or_else(|| Fallo::no_soportado("el brillo (el firmware no dejó configurada la luz del panel)"))?;
    // Nunca a cero del todo: la pantalla quedaría sin manera de verse.
    let ciclo = ((u64::from(periodo) * u64::from(brillo)) / 65_535).max(u64::from(periodo) / 100) as u32;
    if junto(m, chip) {
        m.escribir(BLC_FRECUENCIA, periodo << 16 | (ciclo & 0xffff));
    } else {
        m.escribir(BLC_CICLO, ciclo);
    }
    Ok(())
}

pub fn luz(m: &Mmio, encendida: bool) {
    m.cambiar(BLC_CTL, BLC_ENCENDIDA, if encendida { BLC_ENCENDIDA } else { 0 });
}

/// Presencia en vivo del puerto `puerto` según el chip; `None` si no se sabe.
pub fn enchufado(m: &Mmio, chip: &Chip, puerto: u8) -> Option<bool> {
    const SDE_ISR: u32 = 0xc4000;
    const PUERTO_ISR: u32 = 0x44440;
    const HPD_CTL: u32 = 0xc4030;
    let bit = if chip.es_atom9() {
        return (puerto < 3).then(|| m.leer(PUERTO_ISR) & (1 << (3 + puerto)) != 0);
    } else if chip.pantalla == 9 {
        // PCH de Sunrise Point en adelante.
        let (habilita, bit) = match puerto {
            0 => (28, 24),
            1 => (4, 21),
            2 => (12, 22),
            3 => (20, 23),
            _ => return None,
        };
        m.cambiar(HPD_CTL, 0, 1 << habilita);
        bit
    } else {
        if puerto >= 3 {
            return None;
        }
        m.cambiar(HPD_CTL, 0, 8 << (puerto * 4));
        16 + u32::from(puerto)
    };
    Some(m.leer(SDE_ISR) & (1 << bit) != 0)
}
