//! SDCA (MIPI SoundWire Device Class for Audio): los controles de una función,
//! direccionados por función, entidad, control y canal.

use controlador::familias::sonido::AparatoSoundWire;
use controlador::{Con, Fallo};

use crate::registros::*;

/// La dirección de un control SDCA.
pub const fn control(funcion: u8, entidad: u8, control: u8, canal: u8) -> u32 {
    let (f, e, c, n) = (funcion as u32, entidad as u32, control as u32, canal as u32);
    (1 << 30)
        | ((f & 0x7) << 22)
        | ((e & 0x40) << 15)
        | ((e & 0x3f) << 7)
        | ((c & 0x30) << 15)
        | ((c & 0x0f) << 3)
        | ((n & 0x38) << 12)
        | (n & 0x07)
}

/// El bit que marca el byte alto de un control de 16 bits (MBQ).
const MBQ: u32 = 1 << 13;

/// Escribe un control de 16 bits: primero el byte alto en la dirección MBQ y
/// después el bajo en la base, que aplica los dos.
pub fn escribir16(a: &dyn AparatoSoundWire, registro: u32, valor: u16) -> Result<(), Fallo> {
    a.escribir(registro | MBQ, (valor >> 8) as u8).con("control SDCA (byte alto)")?;
    a.escribir(registro, valor as u8).con("control SDCA")
}

/// Lee un control de 16 bits (la lectura del byte bajo congela el alto).
pub fn leer16(a: &dyn AparatoSoundWire, registro: u32) -> Result<u16, Fallo> {
    let bajo = a.leer(registro).con("control SDCA")?;
    let alto = a.leer(registro | MBQ).con("control SDCA (byte alto)")?;
    Ok(u16::from_le_bytes([bajo, alto]))
}

/// Las interrupciones SDCA pendientes (una por bit), que quedan borradas.
pub fn interrupciones(a: &dyn AparatoSoundWire) -> Result<u32, Fallo> {
    let mut todas = 0u32;
    for i in 0..4 {
        let r = SCP_SDCA_INT1 + i;
        let v = a.leer(r).con("SCP_SDCA_Int")?;
        if v != 0 {
            a.escribir(r, v).con("SCP_SDCA_Int")?;
        }
        todas |= u32::from(v) << (8 * i);
    }
    Ok(todas)
}

/// Deja avisar a las interrupciones SDCA de la máscara.
pub fn habilitar(a: &dyn AparatoSoundWire, mascara: u32) -> Result<(), Fallo> {
    for (i, byte) in mascara.to_le_bytes().into_iter().enumerate() {
        a.escribir(SCP_SDCA_INTMASK1 + i as u32, byte).con("SCP_SDCA_IntMask")?;
    }
    Ok(())
}
