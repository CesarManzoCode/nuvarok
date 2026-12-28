//! La recepción: una lista de descriptores cuyo último se apunta a sí mismo,
//! para que el chip no se quede sin dónde escribir.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::{Coherente, Dma, publicar, recoger};

use crate::chip::Chip;
use crate::desc::{self, EstadoRx};

const CUANTOS: usize = 64;
const PAGINA: usize = 4096;
const DATOS: usize = 64;
const LARGO: usize = PAGINA - DATOS;

pub struct Recepcion {
    buffers: Vec<Coherente>,
    /// El orden de la lista; el primero es el que el chip llena antes.
    lista: VecDeque<usize>,
    /// Se está tirando una trama que no cupo en un buffer.
    cortando: bool,
    pub desbordes: u64,
}

impl Recepcion {
    pub fn nueva(dma: &Dma) -> Result<Recepcion, Fallo> {
        let mut buffers = Vec::with_capacity(CUANTOS);
        for _ in 0..CUANTOS {
            buffers.push(dma.coherente(PAGINA)?);
        }
        Ok(Recepcion { buffers, lista: VecDeque::new(), cortando: false, desbordes: 0 })
    }

    /// Deja el descriptor vacío y apuntándose a sí mismo.
    fn preparar(&self, i: usize) {
        let Some(m) = self.buffers.get(i) else { return };
        let mut d = desc::preparar_rx(m.bus() as u32 + DATOS as u32, LARGO as u32);
        d[0] = m.bus() as u32;
        for (k, w) in d.iter().enumerate() {
            m.escribir::<u32>(4 * k, *w);
        }
    }

    fn enlazar(&self, desde: usize, hacia: usize) {
        if let (Some(a), Some(b)) = (self.buffers.get(desde), self.buffers.get(hacia)) {
            a.escribir::<u32>(0, b.bus() as u32);
        }
    }

    /// Rearma la lista entera y arranca el DMA.
    pub fn arrancar(&mut self, chip: &mut Chip) {
        self.cortando = false;
        self.lista = (0..self.buffers.len()).collect();
        for i in 0..self.buffers.len() {
            self.preparar(i);
        }
        for i in 1..self.buffers.len() {
            self.enlazar(i - 1, i);
        }
        publicar();
        if let Some(m) = self.buffers.first() {
            chip.empezar_rx_dma(m.bus() as u32);
        }
    }

    /// Las tramas que el chip terminó, con su estado; los errores físicos
    /// vienen sin datos.
    pub fn recoger(&mut self, chip: &mut Chip) -> Vec<(Vec<u8>, EstadoRx)> {
        let mut salida = Vec::new();
        for _ in 0..self.buffers.len() {
            let Some(&i) = self.lista.front() else { break };
            let Some(m) = self.buffers.get(i) else { break };
            // El chip puede seguir en un descriptor que se apunta a sí mismo.
            if chip.rx_dma_actual() == m.bus() as u32 || m.leer32(5 * 4) & 1 == 0 {
                break;
            }
            recoger();
            let mut d = [0u32; desc::PALABRAS];
            for (k, w) in d.iter_mut().enumerate() {
                *w = m.leer32(4 * k);
            }
            let Some(e) = desc::estado_rx(chip.ver, &d) else { break };
            let largo = usize::from(e.largo);
            if e.sigue || self.cortando {
                if !e.sigue {
                    self.desbordes = self.desbordes.wrapping_add(1);
                }
                self.cortando = e.sigue;
            } else if largo <= LARGO && (largo > 0 || e.fisico.is_some()) {
                let mut datos = alloc::vec![0u8; largo];
                m.copiar_de(DATOS, &mut datos);
                salida.push((datos, e));
            }
            // Vuelve al final de la lista.
            self.lista.pop_front();
            self.preparar(i);
            publicar();
            if let Some(&ultimo) = self.lista.back() {
                self.enlazar(ultimo, i);
            }
            self.lista.push_back(i);
        }
        publicar();
        salida
    }
}
