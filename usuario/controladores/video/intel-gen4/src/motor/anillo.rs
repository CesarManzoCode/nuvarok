//! El anillo de órdenes: un búfer circular en la GGTT que el módulo llena y el
//! motor lee.

use alloc::vec::Vec;

use controlador::pci::dma;
use controlador::Fallo;

use super::ordenes::NADA;
use crate::memoria::Bufers;
use crate::mmio::Mmio;

pub struct Anillo {
    pub bufer: u32,
    pub direccion: u64,
    cpu: usize,
    pub bytes: u32,
    /// Dónde va la próxima orden.
    pub cola: u32,
    /// Hasta dónde ha leído seguro el motor: el fin del último trabajo hecho.
    pub leido: u32,
}

impl Anillo {
    pub fn nuevo(regs: &Mmio, bufers: &mut Bufers, bytes: u32) -> Result<Anillo, Fallo> {
        let (bufer, direccion) = bufers.interno(regs, u64::from(bytes))?;
        let cpu = bufers.dar_mut(bufer)?.cpu()?;
        Ok(Anillo { bufer, direccion, cpu, bytes, cola: 0, leido: 0 })
    }

    /// Bytes que se pueden escribir sin pisar lo que falta por leer.
    fn libre(&self) -> u32 {
        (self.leido + self.bytes - self.cola - 8) % self.bytes
    }

    /// Si caben `palabras`, contando el hueco hasta el final del búfer.
    pub fn cabe(&self, palabras: usize) -> bool {
        let pide = (palabras as u32 + 1) * 4;
        let hasta_el_final = self.bytes - self.cola;
        let total = if pide > hasta_el_final { hasta_el_final + pide } else { pide };
        total <= self.libre()
    }

    fn poner(&mut self, palabra: u32) {
        // SEGURIDAD: `cola` es múltiplo de 4 y menor que `bytes`, dentro del
        // mapeo propio del búfer, que vive mientras el anillo.
        unsafe { core::ptr::write_volatile((self.cpu + self.cola as usize) as *mut u32, palabra) };
        self.cola = (self.cola + 4) % self.bytes;
    }

    /// Escribe las órdenes, completadas a un múltiplo de 8 bytes. Las de un
    /// trabajo no se parten entre el final y el comienzo. Antes hay que mirar
    /// `cabe`.
    pub fn escribir(&mut self, ordenes: &[u32]) {
        let pide = (ordenes.len() as u32 + ordenes.len() as u32 % 2) * 4;
        if pide > self.bytes - self.cola {
            while self.cola != 0 {
                self.poner(NADA);
            }
        }
        for &p in ordenes {
            self.poner(p);
        }
        if ordenes.len() % 2 != 0 {
            self.poner(NADA);
        }
        // Lo escrito tiene que estar en memoria antes de mover la cola.
        dma::barrera();
    }

    /// Vuelve al comienzo (tras reiniciar el motor).
    pub fn vaciar(&mut self) {
        self.cola = 0;
        self.leido = 0;
    }
}

/// Una lista de órdenes por construir.
pub type Ordenes = Vec<u32>;
