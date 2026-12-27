//! Los búferes de datos que se le prestan a los chips con anillos.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::{Coherente, Dma};

/// Bytes de cada búfer.
pub const BUFFER: usize = 2048;
const POR_TROZO: usize = 256;

/// `n` búferes de 2048 bytes que se le prestan al chip.
pub struct Zona {
    trozos: Vec<Coherente>,
}

impl Zona {
    pub fn nueva(dma: &Dma, n: usize) -> Result<Zona, Fallo> {
        let mut trozos = Vec::new();
        for _ in 0..n.div_ceil(POR_TROZO) {
            trozos.push(dma.coherente(POR_TROZO * BUFFER)?);
        }
        Ok(Zona { trozos })
    }

    pub fn bus(&self, i: usize) -> u64 {
        self.trozos.get(i / POR_TROZO).map_or(0, |t| t.bus_en((i % POR_TROZO) * BUFFER))
    }

    /// Copia desde el byte `d` del búfer `i`; nada si no cabe en él.
    pub fn leer(&self, i: usize, d: usize, destino: &mut [u8]) {
        if let Some(t) = self.trozos.get(i / POR_TROZO)
            && d.saturating_add(destino.len()) <= BUFFER
        {
            t.copiar_de((i % POR_TROZO) * BUFFER + d, destino);
        }
    }

    pub fn escribir(&self, i: usize, datos: &[u8]) {
        if let Some(t) = self.trozos.get(i / POR_TROZO)
            && datos.len() <= BUFFER
        {
            t.copiar_a((i % POR_TROZO) * BUFFER, datos);
        }
    }
}
