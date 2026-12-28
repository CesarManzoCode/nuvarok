//! Los tres enlaces I²S/TDM y los relojes que les pone el ACP.

use controlador::familias::sonido::Sentido;

use crate::chip::{Chip, Familia};
use crate::registros::*;

/// El reloj del que salen los de trama y de bit cuando el ACP es amo, en Hz.
const RELOJ_MAESTRO_HZ: u32 = 196_608_000;

/// Con el mismo número que se le da al servicio como puerto del códec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instancia {
    /// I2S SP.
    Sp,
    /// El de Bluetooth.
    Bt,
    /// El de auriculares (HS).
    Hs,
}

impl Instancia {
    pub fn de_puerto(puerto: u32) -> Option<Instancia> {
        match puerto {
            1 => Some(Instancia::Sp),
            2 => Some(Instancia::Bt),
            3 => Some(Instancia::Hs),
            _ => None,
        }
    }

    pub fn puerto(self) -> u32 {
        match self {
            Instancia::Sp => 1,
            Instancia::Bt => 2,
            Instancia::Hs => 3,
        }
    }

    pub fn existe(self, familia: Familia) -> bool {
        match self {
            Instancia::Sp => true,
            Instancia::Bt => familia != Familia::VanGogh,
            Instancia::Hs => !matches!(familia, Familia::Raven | Familia::Renoir),
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Instancia::Sp => "SP",
            Instancia::Bt => "BT",
            Instancia::Hs => "HS",
        }
    }

    /// Registros del DMA de un sentido.
    pub fn dma(self, chip: &Chip, sentido: Sentido) -> usize {
        let enlace = match self {
            Instancia::Sp => 0x00,
            Instancia::Bt => 0x48,
            Instancia::Hs => 0x90,
        };
        chip.dma_i2s + enlace + if sentido == Sentido::Salida { 0x24 } else { 0 }
    }

    /// `IER`; detrás van `IRER`, `RXFRMT`, `ITER` y `TXFRMT`.
    pub fn ier(self) -> usize {
        match self {
            Instancia::Sp => 0x2400,
            Instancia::Bt => 0x2800,
            Instancia::Hs => 0x2814,
        }
    }

    /// `IRER` o `ITER`.
    pub fn marcha(self, sentido: Sentido) -> usize {
        self.ier() + if sentido == Sentido::Salida { 0x0c } else { 0x04 }
    }

    pub fn mstrclkgen(self) -> usize {
        match self {
            Instancia::Sp => 0x2414,
            Instancia::Bt => 0x2418,
            Instancia::Hs => 0x241c,
        }
    }

    /// Dónde va su FIFO dentro de la memoria del ACP.
    pub fn fifo(self, chip: &Chip, sentido: Sentido) -> u32 {
        let salida = sentido == Sentido::Salida;
        let desplazamiento = match (self, salida) {
            (Instancia::Sp, true) => 0x500,
            (Instancia::Sp, false) => 0x700,
            // En Van Gogh no hay BT y su HS va en este sitio.
            (Instancia::Bt, true) => 0x900,
            (Instancia::Bt, false) => 0xb00,
            (Instancia::Hs, true) if chip.familia == Familia::VanGogh => 0x900,
            (Instancia::Hs, false) if chip.familia == Familia::VanGogh => 0xb00,
            (Instancia::Hs, true) => 0xd00,
            (Instancia::Hs, false) => 0xf00,
        };
        chip.sram + desplazamiento
    }
}

/// Lo que se escribe en `MSTRCLKGEN` para `frecuencia` Hz en dos ranuras de
/// `bits`. `None` si el divisor no sale entero.
pub fn reloj(chip: &Chip, frecuencia: u32, bits: u32) -> Option<u32> {
    let por_trama = bits.checked_mul(2)?;
    let bit_hz = frecuencia.checked_mul(por_trama)?;
    if bit_hz == 0 || RELOJ_MAESTRO_HZ % bit_hz != 0 {
        return None;
    }
    let divisor = RELOJ_MAESTRO_HZ / bit_hz;
    let donde = if matches!(chip.familia, Familia::Acp63 | Familia::Acp70) { 13 } else { 11 };
    Some(RELOJ_AMO | por_trama << 2 | divisor << donde)
}
