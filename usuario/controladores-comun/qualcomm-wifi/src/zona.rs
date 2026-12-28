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

    /// Los `largo` bytes de una trama que empieza en el byte `desde` del búfer
    /// `i` y sigue en los de `resto`, pasados sus primeros `cabeza` bytes.
    /// `None` si no están todos.
    pub fn juntar(&self, i: usize, desde: usize, resto: &[usize], cabeza: usize, largo: usize) -> Option<Vec<u8>> {
        let mut datos = alloc::vec![0u8; largo];
        let mut hecho = 0;
        for (b, d) in core::iter::once((i, desde)).chain(resto.iter().map(|&b| (b, cabeza))) {
            let cuanto = (largo - hecho).min(BUFFER.saturating_sub(d));
            self.leer(b, d, datos.get_mut(hecho..hecho + cuanto)?);
            hecho += cuanto;
        }
        (hecho == largo).then_some(datos)
    }

    pub fn escribir(&self, i: usize, datos: &[u8]) {
        if let Some(t) = self.trozos.get(i / POR_TROZO)
            && datos.len() <= BUFFER
        {
            t.copiar_a((i % POR_TROZO) * BUFFER, datos);
        }
    }
}
