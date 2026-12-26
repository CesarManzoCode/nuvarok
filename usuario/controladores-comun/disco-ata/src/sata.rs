//! El enlace SATA por sus registros SStatus, SError y SControl, y lo que se le
//! dice a un disco SATA al ponerlo en marcha.

use controlador::espera;
use controlador::familias::almacenamiento::RegistrosAta;

use crate::{Protocolo, Tarea};

/// Los registros SCR de un puerto.
pub trait Scr {
    fn estado(&self) -> u32;
    fn control(&self, valor: u32);
    /// Borra SError (se escriben unos).
    fn borrar_errores(&self);
}

/// Hay aparato y el enlace está en marcha (DET = 3).
pub fn presente(s: &impl Scr) -> bool {
    s.estado() & 0xf == 3
}

/// Mbit/s de datos según la generación negociada.
pub fn velocidad(estado: u32) -> u32 {
    match estado >> 4 & 0xf {
        1 => 1500,
        2 => 3000,
        3 => 6000,
        _ => 0,
    }
}

/// COMRESET. `true` si tras él hay un enlace en marcha.
pub fn reiniciar(s: &impl Scr) -> bool {
    // DET = 1 reinicia; IPM = 3 prohíbe los estados de ahorro del enlace.
    s.control(0x301);
    espera::pausa_ms(2);
    s.control(0x300);
    let subio = espera::hasta(200_000, || s.estado() & 0xf == 3);
    if subio {
        // Que el aparato mande su primer estado.
        espera::pausa_ms(20);
    }
    s.borrar_errores();
    subio
}

/// SET FEATURES con el modo de transferencia.
pub fn tarea_modo(codigo: u8) -> Tarea {
    let r = RegistrosAta {
        orden: ata::mas::orden::FIJAR_CARACTERISTICA,
        caracteristicas: u16::from(ata::mas::caracteristica::MODO_TRANSFERENCIA),
        cuenta: u16::from(codigo),
        ..RegistrosAta::default()
    };
    Tarea { r, extendida: false, protocolo: Protocolo::SinDatos, plazo_ms: 5000 }
}

/// El mayor UDMA que declara el IDENTIFY (palabra 88), sin pasar de `tope`.
pub fn ultra(identificacion: &[u8], tope: u8) -> u8 {
    let bits = identificacion.get(176).copied().unwrap_or(0);
    (0..=tope.min(6)).rev().find(|&n| bits & 1 << n != 0).unwrap_or(0)
}

/// Los dos códigos que se le mandan a un disco SATA: PIO4 y su UDMA.
pub fn modos(identificacion: &[u8], tope: u8) -> [u8; 2] {
    [0x0c, 0x40 + ultra(identificacion, tope)]
}
