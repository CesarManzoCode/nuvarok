//! Los mandatos al microcontrolador del chip (H2C): cuatro buzones de 32 bits,
//! con una extensión para los largos. La primera generación y la segunda los
//! ponen en direcciones distintas y numeran distinto los mandatos.

use controlador::fallo::Fallo;

use crate::bus::{Bus, esperar};
use crate::chip::Chip;
use crate::regs as r;

pub(crate) struct H2c {
    nuevo: bool,
    buzon: u8,
}

impl H2c {
    pub fn nuevo(chip: Chip) -> H2c {
        H2c { nuevo: chip.h2c_nuevo(), buzon: 0 }
    }

    /// Tras cargar el firmware los buzones empiezan de cero.
    pub fn reiniciar(&mut self) {
        self.buzon = 0;
    }

    /// `datos[0]` es el número del mandato; hasta 8 bytes (6 en la primera
    /// generación).
    pub fn enviar(&mut self, bus: &dyn Bus, datos: &[u8]) -> Result<(), Fallo> {
        let mut b = [0u8; 8];
        let largo = datos.len().min(8);
        b[..largo].copy_from_slice(&datos[..largo]);
        let n = u16::from(self.buzon % r::H2C_MAX_MBOX as u8);
        esperar("el microcontrolador no vacía su buzón de mandatos", 100, 100, || {
            bus.leer8(r::HMTFR) & (1 << n) == 0
        })?;
        let palabra = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        if largo > 4 {
            if self.nuevo {
                bus.escribir32(r::HMBOX_EXT0_8723B + n * 4, palabra(4));
            } else {
                bus.escribir16(r::HMBOX_EXT_0 + n * 2, u16::from_le_bytes([b[4], b[5]]));
            }
        }
        bus.escribir32(r::HMBOX_0 + n * 4, palabra(0));
        self.buzon = (self.buzon + 1) % r::H2C_MAX_MBOX as u8;
        match bus.tomar_error() {
            Some(e) => Err(e.en("mandar una orden al microcontrolador")),
            None => Ok(()),
        }
    }
}
