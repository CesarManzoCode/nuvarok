//! El ahorro por compuertas de reloj de los bloques que no dibujan: el
//! controlador de memoria, la coherencia de memoria del procesador (HDP) y, en
//! Southern Islands, los motores de copia.

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

/// Controlador de memoria: los mismos registros en las tres familias.
const MC: [u32; 9] = [0x082e, 0x0830, 0x082f, 0x091e, 0x0cd4, 0x0993, 0x0992, 0x0994, 0x0570];
const MC_COMPUERTA: u32 = 1 << 18;
const MC_SUENO: u32 = 1 << 19;
const HDP_HOST_PATH_CNTL: u32 = 0x0b00;
const HDP_SIN_COMPUERTA: u32 = 1 << 23;
const HDP_MEM_POWER_LS: u32 = 0x0bd4;
const HDP_SUENO: u32 = 1;
/// Los dos motores de copia de Southern Islands.
const DMA_POWER_CNTL: u32 = 0x342f;
const DMA_CLK_CTRL: u32 = 0x3430;
const DMA_SEGUNDO: u32 = 0x0200;
const DMA_SIN_SUENO: u32 = 1 << 8;

/// Enciende lo que este chip admite. Se repite tras cada suspensión.
pub fn encender(chip: Chip, mmio: &Mmio) {
    if matches!(chip, Chip::Topaz | Chip::VegaM) {
        return;
    }
    mmio.cambiar(HDP_HOST_PATH_CNTL, HDP_SIN_COMPUERTA, 0);
    mmio.cambiar(HDP_MEM_POWER_LS, 0, HDP_SUENO);
    if !chip.integrada() {
        // Tahiti no duerme las memorias del controlador.
        let bits = if chip == Chip::Tahiti { MC_COMPUERTA } else { MC_COMPUERTA | MC_SUENO };
        for registro in MC {
            mmio.cambiar(registro, 0, bits);
        }
    }
    if chip.familia() == Familia::Si {
        for motor in [0, DMA_SEGUNDO] {
            mmio.cambiar(DMA_POWER_CNTL + motor, DMA_SIN_SUENO, 0);
            mmio.escribir(DMA_CLK_CTRL + motor, 0x0000_0100);
        }
    }
}
