//! Búferes de DMA del mismo tamaño, repartidos en varios bloques contiguos para
//! no pedir uno enorme.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::{Coherente, Dma};

/// Lo que mide como mucho un bloque, salvo que un búfer ya mida más.
const BLOQUE: usize = 64 * 1024;

pub struct Buferes {
    bloques: Vec<Coherente>,
    por_bloque: usize,
    tam: usize,
    cantidad: usize,
}

impl Buferes {
    /// `cantidad` búferes de `tam` bytes; `tam` se redondea a potencia de dos
    /// (al menos 256), así cada uno queda alineado a su tamaño hasta 4 KiB.
    pub fn nuevos(dma: &Dma, cantidad: usize, tam: usize) -> Result<Buferes, Fallo> {
        let tam = tam.max(256).next_power_of_two();
        let por_bloque = (BLOQUE / tam).max(1);
        let cantidad = cantidad.max(1);
        let mut bloques = Vec::new();
        let mut faltan = cantidad;
        while faltan != 0 {
            let n = faltan.min(por_bloque);
            bloques.push(dma.coherente(n.saturating_mul(tam))?);
            faltan -= n;
        }
        Ok(Buferes { bloques, por_bloque, tam, cantidad })
    }

    pub fn tam(&self) -> usize {
        self.tam
    }

    pub fn cantidad(&self) -> usize {
        self.cantidad
    }

    fn en(&self, i: usize) -> Option<(&Coherente, usize)> {
        if i >= self.cantidad {
            return None;
        }
        let b = self.bloques.get(i / self.por_bloque)?;
        Some((b, (i % self.por_bloque) * self.tam))
    }

    /// Dirección de bus del búfer `i`; 0 si no existe.
    pub fn bus(&self, i: usize) -> u64 {
        self.en(i).map_or(0, |(b, d)| b.bus_en(d))
    }

    /// Copia en el búfer `i` desde su byte `desde`; recorta lo que no quepa.
    pub fn escribir(&self, i: usize, desde: usize, datos: &[u8]) {
        if let Some((b, d)) = self.en(i) {
            let desde = desde.min(self.tam);
            let n = datos.len().min(self.tam - desde);
            b.copiar_a(d + desde, &datos[..n]);
        }
    }

    /// Añade a `destino` hasta `largo` bytes del búfer `i` desde `desde`.
    pub fn leer(&self, i: usize, desde: usize, largo: usize, destino: &mut Vec<u8>) {
        if let Some((b, d)) = self.en(i) {
            let desde = desde.min(self.tam);
            let n = largo.min(self.tam - desde);
            let antes = destino.len();
            destino.resize(antes + n, 0);
            b.copiar_de(d + desde, &mut destino[antes..]);
        }
    }

    /// Pone ceros en los primeros `largo` bytes del búfer `i`.
    pub fn limpiar(&self, i: usize, largo: usize) {
        if let Some((b, d)) = self.en(i) {
            b.poner_cero(d, largo.min(self.tam));
        }
    }
}
