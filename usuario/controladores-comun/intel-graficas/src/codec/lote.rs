//! Las órdenes de un trabajo de video, armadas en memoria antes de mandarlas.

use alloc::vec::Vec;

/// La cabecera de una orden de los motores de video y de mejora.
pub(crate) const fn cabecera(tubo: u32, grupo: u32, a: u32, b: u32) -> u32 {
    3 << 29 | tubo << 27 | grupo << 24 | a << 21 | b << 16
}

#[derive(Default)]
pub(crate) struct Lote {
    pub palabras: Vec<u32>,
}

impl Lote {
    /// Añade una orden de `largo` palabras en cero con su cabecera y devuelve
    /// el sitio para llenarla: la palabra 0 es la cabecera.
    pub fn orden(&mut self, cabecera: u32, largo: usize) -> &mut [u32] {
        let desde = self.palabras.len();
        self.palabras.resize(desde + largo.max(2), 0);
        let orden = &mut self.palabras[desde..];
        orden[0] = cabecera | (largo.max(2) - 2) as u32;
        orden
    }

    pub fn palabra(&mut self, p: u32) {
        self.palabras.push(p);
    }
}

/// Pone una dirección de 48 bits en las palabras `i` e `i + 1` de una orden.
pub(crate) fn direccion(orden: &mut [u32], i: usize, va: u64) {
    orden[i] = va as u32;
    orden[i + 1] = (va >> 32) as u32;
}
