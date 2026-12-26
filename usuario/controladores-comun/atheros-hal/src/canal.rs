//! El canal tal como lo entiende el chip.

use controlador::Fallo;
use controlador::familias::wifi::{Ancho, Canal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanalAth {
    /// Centro del canal primario de 20 MHz (el de control), en MHz.
    pub mhz: u16,
    /// +1 si el canal secundario va arriba, -1 si abajo, 0 en 20 MHz.
    pub extension: i8,
    pub ht: bool,
}

impl CanalAth {
    pub fn de(c: &Canal) -> Result<CanalAth, Fallo> {
        let mhz = c.primario;
        if !(2312..=2732).contains(&mhz) && !(4920..=6100).contains(&mhz) {
            return Err(Fallo::no_soportado(&alloc::format!("canal de {} MHz", mhz)));
        }
        let (extension, ht) = match c.ancho {
            Ancho::M20SinHt => (0, false),
            Ancho::M20 => (0, true),
            Ancho::M40 => (if c.centro > mhz { 1 } else { -1 }, true),
            a => return Err(Fallo::no_soportado(&alloc::format!("ancho de {} MHz", a.mhz()))),
        };
        Ok(CanalAth { mhz, extension, ht })
    }

    pub fn veinte(mhz: u16) -> CanalAth {
        CanalAth { mhz, extension: 0, ht: false }
    }

    pub fn es_5g(&self) -> bool {
        self.mhz >= 4000
    }

    pub fn es_40(&self) -> bool {
        self.extension != 0
    }

    /// Frecuencia del sintetizador: el centro de todo el ancho.
    pub fn centro(&self) -> u16 {
        self.mhz.saturating_add_signed(10 * i16::from(self.extension))
    }

    /// Centro del canal secundario.
    pub fn secundario(&self) -> u16 {
        self.mhz.saturating_add_signed(20 * i16::from(self.extension))
    }
}
