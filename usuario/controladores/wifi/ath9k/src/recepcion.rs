//! Los buffers de recepción: en AR9002 una lista enlazada de descriptores; en
//! AR9003 dos colas del chip (alta y baja prioridad) con el estado delante de
//! cada trama.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use atheros_hal::ath9::Ath9;
use atheros_hal::ath9::desc::{self, Recibida};
use controlador::pci::{Coherente, Dma, publicar, recoger};
use controlador::Fallo;

const PAGINA: usize = 4096;
/// Dónde empiezan los datos en AR9002, tras el descriptor.
const DATOS_9002: usize = 128;
const LARGO_9002: usize = 3968;
/// En AR9003 el estado ocupa el principio del buffer.
const DATOS_9003: usize = desc::PALABRAS_RX_9003 * 4;
const LARGO_9003: usize = 4000;
const CUANTOS_9002: usize = 128;
/// Profundidad de las dos colas de AR9003.
const ALTA: usize = 16;
const BAJA: usize = 128;

pub struct Recepcion {
    buffers: Vec<Coherente>,
    ar9003: bool,
    /// AR9002: el orden de la lista, el primero es el que el chip llena ahora.
    lista: VecDeque<usize>,
    alta: VecDeque<usize>,
    baja: VecDeque<usize>,
    /// Se está tirando una trama que no cupo en un buffer.
    cortando: bool,
    pub desbordes: u64,
}

impl Recepcion {
    pub fn nueva(dma: &Dma, ar9003: bool) -> Result<Recepcion, Fallo> {
        let cuantos = if ar9003 { ALTA + BAJA } else { CUANTOS_9002 };
        let mut buffers = Vec::with_capacity(cuantos);
        for _ in 0..cuantos {
            buffers.push(dma.coherente(PAGINA)?);
        }
        Ok(Recepcion {
            buffers,
            ar9003,
            lista: VecDeque::new(),
            alta: VecDeque::new(),
            baja: VecDeque::new(),
            cortando: false,
            desbordes: 0,
        })
    }

    fn preparar_9002(&self, i: usize) {
        let Some(m) = self.buffers.get(i) else { return };
        let d = desc::para_recibir_9002(0, m.bus() as u32 + DATOS_9002 as u32, LARGO_9002 as u16);
        for (k, w) in d.iter().enumerate() {
            m.escribir::<u32>(4 * k, *w);
        }
    }

    /// Da todos los buffers al chip y arranca la recepción.
    pub fn arrancar(&mut self, ah: &mut Ath9) {
        self.cortando = false;
        if self.ar9003 {
            self.alta.clear();
            self.baja.clear();
            ah.fijar_tam_buffer(LARGO_9003 as u32);
            for i in 0..self.buffers.len() {
                if let Some(m) = self.buffers.get(i) {
                    m.poner_cero(0, DATOS_9003);
                    publicar();
                    let alta = i < ALTA;
                    ah.entregar_buffer(alta, m.bus() as u32);
                    if alta { self.alta.push_back(i) } else { self.baja.push_back(i) }
                }
            }
            ah.arrancar_recepcion();
            return;
        }
        self.lista = (0..self.buffers.len()).collect();
        for i in 0..self.buffers.len() {
            self.preparar_9002(i);
        }
        for i in 0..self.buffers.len().saturating_sub(1) {
            if let (Some(m), Some(s)) = (self.buffers.get(i), self.buffers.get(i + 1)) {
                m.escribir::<u32>(0, s.bus() as u32);
            }
        }
        publicar();
        if let Some(m) = self.buffers.first() {
            ah.poner_inicio_de_recepcion(m.bus() as u32);
        }
        ah.arrancar_recepcion();
    }

    /// Devuelve un buffer de AR9002 al final de la lista.
    fn reponer_9002(&mut self, i: usize) {
        self.preparar_9002(i);
        publicar();
        if let (Some(&ultimo), Some(m)) = (self.lista.back(), self.buffers.get(i))
            && let Some(u) = self.buffers.get(ultimo)
        {
            u.escribir::<u32>(0, m.bus() as u32);
        }
        self.lista.push_back(i);
    }

    fn estado_9002(&self, i: usize) -> Option<Recibida> {
        let m = self.buffers.get(i)?;
        if m.leer32(12 * 4) & 1 == 0 {
            return None;
        }
        recoger();
        let mut d = [0u32; desc::PALABRAS_RX_9002];
        for (k, w) in d.iter_mut().enumerate() {
            *w = m.leer32(4 * k);
        }
        desc::recibida_9002(&d)
    }

    fn datos(&self, i: usize, desde: usize, tope: usize, r: &Recibida) -> Option<Vec<u8>> {
        let m = self.buffers.get(i)?;
        let largo = usize::from(r.largo);
        if largo == 0 || largo > tope {
            return None;
        }
        let mut d = alloc::vec![0u8; largo];
        m.copiar_de(desde, &mut d);
        Some(d)
    }

    /// Lo que se hace con cada buffer lleno: las tramas partidas se tiran.
    fn tomar(&mut self, i: usize, desde: usize, tope: usize, r: Recibida, salida: &mut Vec<(Vec<u8>, Recibida)>) {
        if r.sigue || self.cortando {
            if !r.sigue {
                self.desbordes = self.desbordes.wrapping_add(1);
            }
            self.cortando = r.sigue;
            return;
        }
        if let Some(d) = self.datos(i, desde, tope, &r) {
            salida.push((d, r));
        }
    }

    /// Las tramas que ya llegaron, con su estado. Vuelve a dar sus buffers.
    pub fn recoger(&mut self, ah: &mut Ath9) -> Vec<(Vec<u8>, Recibida)> {
        let mut salida = Vec::new();
        if self.ar9003 {
            self.recoger_9003(ah, true, &mut salida);
            self.recoger_9003(ah, false, &mut salida);
            return salida;
        }
        for _ in 0..CUANTOS_9002 {
            let Some(&i) = self.lista.front() else { break };
            let estado = self.estado_9002(i);
            let r = match estado {
                Some(r) => Some(r),
                // Hay chips que dejan un descriptor sin marcar: si el siguiente ya
                // está, este se perdió.
                None if self.lista.get(1).and_then(|&s| self.estado_9002(s)).is_some() => None,
                None => break,
            };
            self.lista.pop_front();
            if let Some(r) = r {
                self.tomar(i, DATOS_9002, LARGO_9002, r, &mut salida);
            }
            self.reponer_9002(i);
        }
        salida
    }

    fn recoger_9003(&mut self, ah: &mut Ath9, alta: bool, salida: &mut Vec<(Vec<u8>, Recibida)>) {
        let profundidad = if alta { ALTA } else { BAJA };
        for _ in 0..profundidad {
            let cola = if alta { &self.alta } else { &self.baja };
            let Some(&i) = cola.front() else { return };
            let Some(m) = self.buffers.get(i) else { return };
            if m.leer32(11 * 4) & 1 == 0 {
                return;
            }
            recoger();
            let mut d = [0u32; desc::PALABRAS_RX_9003];
            for (k, w) in d.iter_mut().enumerate() {
                *w = m.leer32(4 * k);
            }
            let cola = if alta { &mut self.alta } else { &mut self.baja };
            cola.pop_front();
            if let Some(r) = desc::recibida_9003(&d) {
                self.tomar(i, DATOS_9003, LARGO_9003, r, salida);
            }
            if let Some(m) = self.buffers.get(i) {
                m.poner_cero(0, DATOS_9003);
                publicar();
                ah.entregar_buffer(alta, m.bus() as u32);
                let cola = if alta { &mut self.alta } else { &mut self.baja };
                cola.push_back(i);
            }
        }
    }

    /// El chip de AR9002 se quedó sin lista: se para y se vuelve a empezar.
    pub fn rearrancar(&mut self, ah: &mut Ath9) -> Result<(), Fallo> {
        self.desbordes = self.desbordes.wrapping_add(1);
        ah.parar_recepcion()?;
        self.arrancar(ah);
        Ok(())
    }
}
