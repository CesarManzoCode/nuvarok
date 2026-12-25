//! Los índices de una cola circular de descriptores.
//!
//! No sabe de la forma de los descriptores: lleva la cuenta de cuáles tiene el
//! aparato. `tomar` da el lugar del próximo que se le entrega y `soltar` el del
//! más viejo que devolvió; siempre queda uno libre, para que lleno y vacío no se
//! confundan en los aparatos que comparan los dos índices.

#[derive(Clone, Copy, Debug)]
pub struct Anillo {
    cantidad: usize,
    /// Próximo que se entrega.
    cabeza: usize,
    /// El más viejo que tiene el aparato.
    cola: usize,
}

impl Anillo {
    /// Un anillo vacío de `cantidad` descriptores (al menos 2).
    pub const fn nuevo(cantidad: usize) -> Anillo {
        assert!(cantidad >= 2, "un anillo necesita al menos dos descriptores");
        Anillo { cantidad, cabeza: 0, cola: 0 }
    }

    pub fn vaciar(&mut self) {
        (self.cabeza, self.cola) = (0, 0);
    }

    pub fn cantidad(&self) -> usize {
        self.cantidad
    }

    /// Los que tiene el aparato.
    pub fn en_uso(&self) -> usize {
        if self.cabeza >= self.cola { self.cabeza - self.cola } else { self.cantidad - self.cola + self.cabeza }
    }

    /// Los que se le pueden entregar.
    pub fn libres(&self) -> usize {
        self.cantidad - 1 - self.en_uso()
    }

    pub fn siguiente(&self, indice: usize) -> usize {
        if indice + 1 >= self.cantidad { 0 } else { indice + 1 }
    }

    /// El índice que se le escribe al aparato: uno más allá del último entregado.
    pub fn cabeza(&self) -> usize {
        self.cabeza
    }

    /// El más viejo que tiene el aparato, sin soltarlo.
    pub fn cola(&self) -> Option<usize> {
        (self.cabeza != self.cola).then_some(self.cola)
    }

    /// Entrega el próximo; `None` si no queda lugar.
    pub fn tomar(&mut self) -> Option<usize> {
        if self.libres() == 0 {
            return None;
        }
        let indice = self.cabeza;
        self.cabeza = self.siguiente(indice);
        Some(indice)
    }

    /// Da por devuelto el más viejo.
    pub fn soltar(&mut self) -> Option<usize> {
        let indice = self.cola()?;
        self.cola = self.siguiente(indice);
        Some(indice)
    }
}
