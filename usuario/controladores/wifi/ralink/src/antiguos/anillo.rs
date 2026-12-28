//! Los anillos de descriptores de los Ralink PCI anteriores: la palabra 0 de
//! cada uno dice si lo tiene el chip, y cada entrada lleva su búfer.

use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::{Coherente, Dma, Registros};

/// Entradas de los anillos de datos y de llegada.
pub const ENTRADAS: usize = 32;
/// Bytes de cada búfer: la trama más larga que se le dice al chip.
pub const TAM: usize = 2432;
/// Bit 0 de la palabra 0 de un descriptor: lo tiene el chip.
pub const DEL_CHIP: u32 = 1;

/// Estos chips numeran sus registros desde el principio del BAR.
pub fn identidad(_r: &Registros, registro: u32) -> Option<usize> {
    Some(registro as usize)
}

/// Lo que se recuerda de cada entrada en vuelo.
#[derive(Clone, Copy, Default)]
pub struct Vuelo {
    pub marca: u32,
    pub estacion: Option<u16>,
    pub x100k: u16,
    pub acuse: bool,
}

pub struct Anillo {
    pub d: Coherente,
    pub b: Coherente,
    pub n: usize,
    /// Bytes de cada descriptor.
    pub paso: usize,
    pub cabeza: usize,
    pub cola: usize,
    pub vuelos: Vec<Vuelo>,
}

impl Anillo {
    pub fn nuevo(dma: &Dma, n: usize, paso: usize) -> Result<Anillo, Fallo> {
        Ok(Anillo { d: dma.coherente(n * paso)?, b: dma.coherente(n * TAM)?, n, paso, cabeza: 0, cola: 0, vuelos: vec![Vuelo::default(); n] })
    }

    pub fn leer(&self, i: usize, palabra: usize) -> u32 {
        self.d.leer32(i * self.paso + palabra * 4)
    }

    pub fn escribir(&self, i: usize, palabra: usize, v: u32) {
        self.d.escribir::<u32>(i * self.paso + palabra * 4, v);
    }

    pub fn base(&self) -> u32 {
        self.d.bus() as u32
    }

    pub fn bufer(&self, i: usize) -> u32 {
        self.b.bus_en(i * TAM) as u32
    }

    pub fn vaciar(&mut self) {
        for i in 0..self.n {
            for p in 0..self.paso / 4 {
                self.escribir(i, p, 0);
            }
            self.vuelos[i] = Vuelo::default();
        }
        self.cabeza = 0;
        self.cola = 0;
    }

    pub fn en_uso(&self) -> usize {
        (self.cabeza + self.n - self.cola) % self.n
    }

    pub fn libres(&self) -> usize {
        self.n - 1 - self.en_uso()
    }
}
