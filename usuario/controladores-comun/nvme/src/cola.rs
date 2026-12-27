//! Un par de colas: la de órdenes, que llena este lado, y la de terminaciones,
//! que llena el aparato. Miden lo mismo, y como en la primera siempre queda un
//! lugar libre la segunda nunca se desborda.

use controlador::Fallo;
use controlador::pci::{Coherente, Dma, Registros, dma};

use crate::datos::{Sqe, reg};

const LARGO_CQE: usize = 16;

/// Una terminación.
#[derive(Clone, Copy, Debug)]
pub struct Cqe {
    pub resultado: u64,
    pub id: u16,
    /// Sin el bit de fase.
    pub estado: u16,
}

pub struct Cola {
    pub numero: u16,
    pub entradas: u16,
    /// El vector que avisa de sus terminaciones.
    pub vector: u32,
    ordenes: Coherente,
    terminaciones: Coherente,
    /// Bytes de cada entrada de órdenes.
    paso: usize,
    fin: u16,
    /// Hasta dónde dijo el aparato que leyó.
    leido: u16,
    cabeza: u16,
    fase: bool,
    timbre: usize,
    paso_timbre: usize,
    /// Hay órdenes puestas sin avisar.
    por_avisar: bool,
}

impl Cola {
    pub fn nueva(dma: &Dma, numero: u16, entradas: u16, paso: usize, paso_timbre: usize) -> Result<Cola, Fallo> {
        let entradas = entradas.max(2);
        Ok(Cola {
            numero,
            entradas,
            vector: 0,
            ordenes: dma.coherente(usize::from(entradas) * paso)?,
            terminaciones: dma.coherente(usize::from(entradas) * LARGO_CQE)?,
            paso,
            fin: 0,
            leido: 0,
            cabeza: 0,
            fase: true,
            timbre: reg::TIMBRES + 2 * usize::from(numero) * paso_timbre,
            paso_timbre,
            por_avisar: false,
        })
    }

    pub fn bus_ordenes(&self) -> u64 {
        self.ordenes.bus()
    }

    pub fn bus_terminaciones(&self) -> u64 {
        self.terminaciones.bus()
    }

    /// Como recién hecha. El aparato tiene que haberla soltado.
    pub fn limpiar(&mut self) {
        self.ordenes.poner_cero(0, self.ordenes.largo());
        self.terminaciones.poner_cero(0, self.terminaciones.largo());
        (self.fin, self.leido, self.cabeza) = (0, 0, 0);
        self.fase = true;
        self.por_avisar = false;
    }

    fn siguiente(&self, n: u16) -> u16 {
        if n + 1 >= self.entradas { 0 } else { n + 1 }
    }

    pub fn hay_lugar(&self) -> bool {
        self.siguiente(self.fin) != self.leido
    }

    /// Pone una orden; antes hay que ver `hay_lugar`.
    pub fn poner(&mut self, orden: &Sqe) {
        self.ordenes.escribir(usize::from(self.fin) * self.paso, orden.0);
        self.fin = self.siguiente(self.fin);
        self.por_avisar = true;
    }

    /// Le avisa al aparato de las órdenes puestas.
    pub fn avisar(&mut self, r: &Registros) {
        if core::mem::take(&mut self.por_avisar) {
            dma::publicar();
            r.escribir32(self.timbre, u32::from(self.fin));
        }
    }

    /// La siguiente terminación, si hay.
    pub fn sacar(&mut self) -> Option<Cqe> {
        let d = usize::from(self.cabeza) * LARGO_CQE;
        // La fase va en la última palabra y cambia en cada vuelta.
        let ultima = self.terminaciones.leer32(d + 12);
        if (ultima >> 16 & 1 != 0) != self.fase {
            return None;
        }
        dma::recoger();
        let leido = (self.terminaciones.leer32(d + 8) & 0xffff) as u16;
        if leido < self.entradas {
            self.leido = leido;
        }
        let resultado = self.terminaciones.leer64(d);
        self.cabeza = self.siguiente(self.cabeza);
        if self.cabeza == 0 {
            self.fase = !self.fase;
        }
        Some(Cqe { resultado, id: ultima as u16, estado: (ultima >> 17) as u16 })
    }

    /// Le devuelve al aparato las terminaciones ya sacadas.
    pub fn soltar(&self, r: &Registros) {
        r.escribir32(self.timbre + self.paso_timbre, u32::from(self.cabeza));
    }
}
