//! Lectura y escritura de las cabeceras de los flujos de video (H.264, H.265,
//! VP9 y AV1) para los módulos de gráficas: los motores de video reciben ya
//! leído lo que aquí se saca. Nada depende de un fabricante. Los datos vienen
//! de fuera y no se confía en ellos: todo se comprueba antes de usarse.

#![no_std]

extern crate alloc;

pub mod av1;
pub mod bits;
pub mod escritura;
pub mod h264;
pub mod h265;
pub mod vp9;

use alloc::vec::Vec;

/// Por qué no se pudo leer un flujo.
pub type Res<T> = Result<T, &'static str>;

/// Reparte los huecos de un búfer de imágenes de referencia entre los búferes
/// del cliente, y guarda de cada uno lo que su norma necesita recordar.
pub struct Huecos<M> {
    huecos: Vec<Option<(u32, M)>>,
}

impl<M> Huecos<M> {
    pub fn nuevo(cuantos: usize) -> Huecos<M> {
        Huecos { huecos: (0..cuantos).map(|_| None).collect() }
    }

    pub fn cuantos(&self) -> usize {
        self.huecos.len()
    }

    /// Suelta los huecos cuyo búfer ya no es referencia.
    pub fn retener(&mut self, referencias: &[u32]) {
        for h in &mut self.huecos {
            if h.as_ref().is_some_and(|(b, _)| !referencias.contains(b)) {
                *h = None;
            }
        }
    }

    pub fn vaciar(&mut self) {
        self.huecos.iter_mut().for_each(|h| *h = None);
    }

    /// Da un hueco al búfer que se va a escribir; el que ya tenía lo pierde.
    pub fn ocupar(&mut self, bufer: u32, datos: M) -> Res<usize> {
        for h in &mut self.huecos {
            if h.as_ref().is_some_and(|(b, _)| *b == bufer) {
                *h = None;
            }
        }
        let libre = self.huecos.iter().position(Option::is_none).ok_or("no quedan huecos para más imágenes de referencia")?;
        if let Some(h) = self.huecos.get_mut(libre) {
            *h = Some((bufer, datos));
        }
        Ok(libre)
    }

    pub fn buscar(&self, bufer: u32) -> Option<(usize, &M)> {
        self.huecos.iter().enumerate().find_map(|(i, h)| h.as_ref().filter(|(b, _)| *b == bufer).map(|(_, m)| (i, m)))
    }

    /// Los ocupados, con su hueco y su búfer.
    pub fn ocupados(&self) -> impl Iterator<Item = (usize, u32, &M)> {
        self.huecos.iter().enumerate().filter_map(|(i, h)| h.as_ref().map(|(b, m)| (i, *b, m)))
    }

    pub fn datos_mut(&mut self, hueco: usize) -> Option<&mut M> {
        self.huecos.get_mut(hueco).and_then(|h| h.as_mut()).map(|(_, m)| m)
    }
}
